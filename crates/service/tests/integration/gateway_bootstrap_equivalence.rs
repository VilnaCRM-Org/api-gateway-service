//! The bootstrap-equivalence gate of NFR-28 (Story 9.3, AC 1) against the compose broker: the
//! policy of the decision corpus is written to `PostgreSQL` through the unit of work, the outbox
//! relay publishes it into a topic of its own, and a gateway pod that bootstraps from that topic
//! serves the version of the database, holds the digest of the database and decides every case of
//! the corpus as `PgPolicyReadRepository` (the reads of `iam-control`) does.

use std::sync::Arc;
use std::time::Duration;

use iam_application::{OutboxRelay, OutboxRelayPorts, SingletonWork as _};
use iam_domain::{PolicyReadRepository, PolicyView};
use iam_infrastructure::{
    ArcSwapPolicySnapshot, KrafkaPolicyLogProducer, PgOutboxStore, PgPolicyReadRepository,
    RelayMode,
};
use service::bootstrap::gateway::policy::start_policy;
use service::bootstrap::{TaskMode, TaskStop, TaskSupervisor};
use shared_domain::UuidGenerator as _;
use shared_infrastructure::id::UuidV7Generator;
use sqlx::PgPool;
use test_support::boot_clock::FakeBootClock;
use test_support::seed::TestRng;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::watch;

use crate::decision_corpus::{mismatches, reads_over, seed_corpus};
use crate::fault_support::{NullBatch, relay_over};
use crate::gateway_bootstrap::{BOUND, adapters_on, create_topic, serves, settings, unique_topic};

/// How many batches of the relay the corpus needs at most; a batch holds 500 rows.
const BATCHES: usize = 10;

fn relay_over_topic(pool: &PgPool, topic: &str) -> OutboxRelay {
    let producer = KrafkaPolicyLogProducer::new(
        &settings(topic),
        RelayMode::Transactional {
            transaction_timeout: Duration::from_secs(10),
        },
    )
    .with_transactional_id(format!("iam-it-relay-{}", UuidV7Generator.generate()));
    relay_over(OutboxRelayPorts {
        store: Arc::new(PgOutboxStore::new(pool.clone())),
        producer: Arc::new(producer),
        inspector: Arc::new(FakeTopicInspector::passing()),
    })
}

async fn unpublished(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM iam_outbox WHERE published_at IS NULL")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Publishes every state row of the database into `topic` through the relay, within [`BOUND`] per
/// batch.
async fn relay_into(pool: &PgPool, topic: &str) {
    let created = tokio::time::timeout(BOUND, create_topic(topic)).await;
    assert!(created.is_ok(), "the topic was not created in time");
    sqlx::query("UPDATE iam_outbox SET topic = $1 WHERE kind = 'state'")
        .bind(topic)
        .execute(pool)
        .await
        .unwrap();
    let relay = relay_over_topic(pool, topic);
    for _batch in 0..BATCHES {
        if unpublished(pool).await == 0 {
            break;
        }
        let published = tokio::time::timeout(BOUND, relay.run(&mut NullBatch)).await;
        published.unwrap().unwrap();
    }
    assert_eq!(
        unpublished(pool).await,
        0,
        "the relay left rows unpublished"
    );
}

/// The version and the digest that the policy epoch of the database holds.
async fn epoch_of(pool: &PgPool) -> (i64, Vec<u8>) {
    sqlx::query_as("SELECT version, digest FROM iam_policy_epoch WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_pod_bootstrapped_from_the_relay_topic_holds_the_database_digest_and_decides_the_corpus_alike(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let subjects = seed_corpus(&pool, &mut rng).await;
    let (version, digest) = epoch_of(&pool).await;
    let topic = unique_topic();
    relay_into(&pool, &topic).await;
    let boot_clock = Arc::new(FakeBootClock::new());
    let (adapters, _captures) = adapters_on(&topic, Arc::<FakeBootClock>::clone(&boot_clock));
    let (stop, stopping) = watch::channel(false);
    let mut tasks = TaskSupervisor::new(TaskMode::Test, stopping);
    let death = start_policy(&adapters, &mut tasks).unwrap();

    serves(&adapters, version).await;

    let snapshot = adapters.cell.current().unwrap();
    assert_eq!(snapshot.digest().as_bytes().to_vec(), digest);
    let view: Arc<dyn PolicyView> = Arc::<ArcSwapPolicySnapshot>::clone(&adapters.cell);
    let sources: [(&'static str, Arc<dyn PolicyReadRepository>); 2] = [
        (
            "postgresql",
            Arc::new(PgPolicyReadRepository::new(pool.clone())),
        ),
        ("bootstrapped pod", reads_over(view, &boot_clock)),
    ];
    assert_eq!(mismatches(&sources, &subjects).await, Vec::<String>::new());
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, TaskStop::Drained);
    drop(death);
}
