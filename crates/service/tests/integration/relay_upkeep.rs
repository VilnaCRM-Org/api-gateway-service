//! The relay publishes while its topic inspection and its outbox cleanup run (Story 1.3 of #23,
//! FR-7): both run in tasks of their own beside the relay batches, so a row committed during a
//! slow inspection or a long cleanup is still published by the next batch, one wake-up later.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use iam_application::{
    BatchOutcome, OutboxRelay, OutboxRelayPorts, OutboxRelaySettings, RelayCleanup,
    RelayInspection, TopicVerdict,
};
use iam_domain::{
    ConfigurationVerdict, KafkaInspectionError, KafkaTopicInspector, OutboxRow, OutboxStore,
    PublishedRow, RelayEpoch, RelayTakeover, RepositoryError,
};
use iam_infrastructure::PgOutboxStore;
use shared_domain::{Clock, UuidGenerator as _};
use shared_infrastructure::clock::SystemClock;
use shared_infrastructure::id::UuidV7Generator;
use shared_infrastructure::persistence::MIGRATOR;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use test_support::policy_log_producer::FakePolicyLogProducer;
use test_support::singleton_leadership::FakeSingletonLeadership;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::{Notify, watch};

/// How long one inspection takes: a new connection, `DescribeConfigs` and `Metadata` on a slow
/// cluster.
const INSPECTION: Duration = Duration::from_millis(500);
/// How long one chunk of the cleanup takes: a large outbox.
const CLEANUP_CHUNK: Duration = Duration::from_millis(1_500);
/// The longest a batch that publishes one row may take while the upkeep runs; far below both
/// delays above, so a batch that waited for either fails.
const ONE_WAKE: Duration = Duration::from_millis(300);

/// An inspector that takes [`INSPECTION`] for each passing verdict, and counts its inspections.
#[derive(Debug, Default)]
struct SlowInspector {
    inspections: AtomicUsize,
}

#[async_trait::async_trait]
impl KafkaTopicInspector for SlowInspector {
    async fn inspect(&self) -> Result<ConfigurationVerdict, KafkaInspectionError> {
        tokio::time::sleep(INSPECTION).await;
        self.inspections.fetch_add(1, Ordering::SeqCst);
        FakeTopicInspector::passing().inspect().await
    }
}

/// The outbox of the database, whose cleanup chunks take [`CLEANUP_CHUNK`] each.
#[derive(Debug)]
struct SlowCleanupStore {
    inner: PgOutboxStore,
    chunks: AtomicUsize,
}

#[async_trait::async_trait]
impl OutboxStore for SlowCleanupStore {
    async fn claim_unpublished(&self, limit: u32) -> Result<Vec<OutboxRow>, RepositoryError> {
        self.inner.claim_unpublished(limit).await
    }

    async fn current_relay_epoch(&self) -> Result<RelayEpoch, RepositoryError> {
        self.inner.current_relay_epoch().await
    }

    async fn take_over_relay(&self) -> Result<RelayTakeover, RepositoryError> {
        self.inner.take_over_relay().await
    }

    async fn mark_published(
        &self,
        published: &[PublishedRow],
        epoch: RelayEpoch,
        at: SystemTime,
    ) -> Result<(), RepositoryError> {
        self.inner.mark_published(published, epoch, at).await
    }

    async fn delete_published_before(
        &self,
        before: SystemTime,
        limit: u32,
    ) -> Result<u64, RepositoryError> {
        self.chunks.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(CLEANUP_CHUNK).await;
        self.inner.delete_published_before(before, limit).await
    }

    async fn oldest_unpublished_at(&self) -> Result<Option<SystemTime>, RepositoryError> {
        self.inner.oldest_unpublished_at().await
    }
}

/// The connections the measured batches share with the cleanup and with the test itself: one for
/// a batch, one for a cleanup chunk and one for the inserts and checks of the test.
const WARM_CONNECTIONS: u32 = 3;

/// A pool on the database of `pool` that keeps its idle connections like the pool of the service
/// (`connect_lazy`, story 1.5 of #23: no idle timeout shorter than the 30-minute lifetime), with
/// [`WARM_CONNECTIONS`] already open.
///
/// The pool of `sqlx::test` closes a connection after one second idle. The test pauses 200 ms
/// between batches and the cleanup holds a connection only every 1.5 s, so that pool kept closing
/// connections and a measured batch then opened a new one: TCP, startup and SCRAM authentication
/// in a debug build, 100-500 ms on a loaded runner, which is neither the inspection nor the cleanup
/// that this test is about. The service never does that in a steady state, so neither does the
/// pool of the test.
async fn warm_pool(pool: &PgPool) -> PgPool {
    let warm = PgPoolOptions::new()
        .max_connections(WARM_CONNECTIONS + 2)
        .idle_timeout(None)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let mut held = Vec::new();
    for _ in 0..WARM_CONNECTIONS {
        held.push(warm.acquire().await.unwrap());
    }
    drop(held);
    warm
}

async fn insert_row(pool: &PgPool, version: i64) -> sqlx::types::Uuid {
    let id = UuidV7Generator.generate().as_uuid();
    sqlx::query(
        "INSERT INTO iam_outbox (id, kind, topic, record_key, payload, policy_version, seq, count,
            digest_after, log_epoch, occurred_at)
        VALUES ($1, 'state', 'iam.policy.state.v1', $2, '{}', $3, 1, 1,
            decode(repeat('00', 16), 'hex'), 0, now())",
    )
    .bind(id)
    .bind(format!("role/{version}"))
    .bind(version)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn is_published(pool: &PgPool, id: sqlx::types::Uuid) -> bool {
    sqlx::query_scalar("SELECT published_at IS NOT NULL FROM iam_outbox WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_row_committed_during_an_inspection_or_a_cleanup_is_published_by_the_next_batch(
    test_pool: PgPool,
) {
    let pool = warm_pool(&test_pool).await;
    let settings = OutboxRelaySettings {
        verdict_ttl: Duration::from_secs(4),
        cleanup_every: Duration::from_millis(100),
        ..OutboxRelaySettings::default()
    };
    let store = Arc::new(SlowCleanupStore {
        inner: PgOutboxStore::new(pool.clone()),
        chunks: AtomicUsize::new(0),
    });
    let inspector = Arc::new(SlowInspector::default());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let verdict = Arc::new(TopicVerdict::default());
    let leading = Arc::new(watch::channel(false).0);
    let relay = OutboxRelay::new(
        OutboxRelayPorts {
            store: Arc::<SlowCleanupStore>::clone(&store),
            producer: Arc::new(FakePolicyLogProducer::acknowledging()),
            inspector: Arc::<SlowInspector>::clone(&inspector),
        },
        Arc::clone(&clock),
        settings,
        Arc::clone(&leading),
    )
    .with_verdict(Arc::clone(&verdict));
    let singleton = relay.into_loop(
        Arc::new(FakeSingletonLeadership::leading()),
        Arc::clone(&clock),
        Arc::new(Notify::new()),
    );
    assert_eq!(singleton.run_batch().await, BatchOutcome::Committed);
    let (stop, stopping) = watch::channel(false);
    let inspection = RelayInspection::new(
        Arc::<SlowInspector>::clone(&inspector),
        Arc::clone(&clock),
        Arc::clone(&verdict),
        &settings,
        leading.subscribe(),
    );
    let cleanup = RelayCleanup::new(
        Arc::<SlowCleanupStore>::clone(&store),
        Arc::clone(&clock),
        settings,
        leading.subscribe(),
    );
    let inspecting = tokio::spawn(inspection.run(stopping.clone()));
    let cleaning = tokio::spawn(cleanup.run(stopping));

    // Nine seconds of batches: more than twice the time to live of the verdict, so batches that had
    // to inspect themselves, or to clean, would show up as at least two slow batches.
    let mut batches = Vec::with_capacity(45);
    for version in 1..=45 {
        let id = insert_row(&pool, version).await;
        let started = tokio::time::Instant::now();
        assert_eq!(singleton.run_batch().await, BatchOutcome::Committed);
        batches.push(started.elapsed());
        assert!(
            is_published(&pool, id).await,
            "row {version} was not published"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    stop.send_replace(true);
    inspecting.await.unwrap();
    cleaning.await.unwrap();
    pool.close().await;
    println!("relay batches during the upkeep: {batches:?}");
    // One slow batch is a stall of the runner. Batches that wait for the upkeep are more than one:
    // the verdict expires and the cleanup is due several times during the run.
    let slow = batches.iter().filter(|batch| **batch >= ONE_WAKE).count();
    assert!(slow <= 1, "{slow} batches were slow: {batches:?}");
    assert!(inspector.inspections.load(Ordering::SeqCst) >= 3);
    assert!(store.chunks.load(Ordering::SeqCst) >= 2);
}
