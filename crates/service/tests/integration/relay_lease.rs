//! Two outbox relays over one database and the compose broker (Story 1.2 of #23, FR-6, NFR-6):
//! the replica that holds the relay lease keeps it across batches without moving `relay_epoch`;
//! when it stops, the other replica takes the lease, bumps the epoch once, fences the stale
//! producer, publishes the current state again and publishes every waiting row exactly once.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use iam_application::{
    BatchOutcome, OutboxRelay, OutboxRelayPorts, OutboxRelaySettings, SingletonLoop,
};
use iam_domain::{
    LogEpoch, OutboxKind, OutboxRow, OutboxStore as _, PolicyDigestValue, PolicyLogError,
    PolicyLogProducer as _, PolicyLogRecord, PolicyLogTail as _, PolicyVersion, PublishedRow,
    RelayEpoch, RepositoryError, TailRecord,
};
use iam_infrastructure::{
    KrafkaPolicyLogProducer, KrafkaPolicyLogTail, PgLeaseLeadership, PgOutboxStore, RelayMode,
    SessionGuard,
};
use shared_domain::{Clock as _, Uuid, UuidGenerator as _};
use shared_infrastructure::clock::SystemClock;
use shared_infrastructure::id::UuidV7Generator;
use shared_infrastructure::persistence::MIGRATOR;
use sqlx::PgPool;
use test_support::clock::ManualClock;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::{Notify, watch};

use crate::gateway_bootstrap::{BOUND, create_topic, settings, unique_topic};

const TRANSACTIONAL: RelayMode = RelayMode::Transactional {
    transaction_timeout: Duration::from_secs(10),
};

/// One control replica: its relay loop, the lease it leads under, its producer and whether it
/// reports relay leadership.
struct Replica {
    singleton: SingletonLoop,
    lease: Arc<PgLeaseLeadership>,
    producer: Arc<KrafkaPolicyLogProducer>,
    leading: watch::Receiver<bool>,
}

impl Replica {
    /// A replica over `pool` that publishes to `topic` under the shared transactional id `id`.
    fn new(pool: &PgPool, topic: &str, id: &str) -> Self {
        let producer = Arc::new(
            KrafkaPolicyLogProducer::new(&settings(topic), TRANSACTIONAL)
                .with_transactional_id(id.to_owned()),
        );
        let lease = Arc::new(PgLeaseLeadership::new(
            pool.clone(),
            OutboxRelay::LEASE_KEY,
            SessionGuard::lenient(None),
        ));
        let clock = Arc::new(ManualClock::at(SystemClock.now()));
        let (sender, leading) = watch::channel(false);
        let relay = OutboxRelay::new(
            OutboxRelayPorts {
                store: Arc::new(PgOutboxStore::new(pool.clone())),
                producer: Arc::<KrafkaPolicyLogProducer>::clone(&producer),
                inspector: Arc::new(FakeTopicInspector::passing()),
            },
            Arc::<ManualClock>::clone(&clock),
            OutboxRelaySettings::default(),
            Arc::new(sender),
        );
        let singleton = relay.into_loop(
            Arc::<PgLeaseLeadership>::clone(&lease),
            clock,
            Arc::new(Notify::new()),
        );
        Self {
            singleton,
            lease,
            producer,
            leading,
        }
    }

    async fn batch(&self) -> BatchOutcome {
        tokio::time::timeout(BOUND, self.singleton.run_batch())
            .await
            .expect("a relay batch did not end in time")
    }

    /// The first batch that is not skipped, once the lease released by the other replica is free:
    /// the server ends the session of a closed connection, and with it the lease, a moment after
    /// the close.
    async fn batch_once_free(&self) -> BatchOutcome {
        for _ in 0..100 {
            let outcome = self.batch().await;
            if outcome != BatchOutcome::Skipped {
                return outcome;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        BatchOutcome::Skipped
    }

    fn leads(&self) -> bool {
        *self.leading.borrow()
    }
}

async fn relay_epoch(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT relay_epoch FROM iam_policy_epoch WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Inserts the unpublished state row `key` of `version`, alone in its version.
async fn state_row(pool: &PgPool, topic: &str, key: &str, version: i64) -> Uuid {
    let id = UuidV7Generator.generate();
    sqlx::query(
        "INSERT INTO iam_outbox (id, kind, topic, record_key, payload, policy_version, seq, count,
            digest_after, log_epoch, occurred_at)
        VALUES ($1, 'state', $2, $3, '{}', $4, 1, 1, decode(repeat('00', 16), 'hex'), 0, now())",
    )
    .bind(id.as_uuid())
    .bind(topic)
    .bind(key)
    .bind(version)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// The relay epoch each row was marked under; `None` while it waits.
async fn marks(pool: &PgPool) -> BTreeMap<Uuid, Option<i64>> {
    let rows: Vec<(sqlx::types::Uuid, Option<i64>)> =
        sqlx::query_as("SELECT id, relay_epoch FROM iam_outbox")
            .fetch_all(pool)
            .await
            .unwrap();
    rows.into_iter()
        .map(|(id, epoch)| (Uuid::from_uuid(id), epoch))
        .collect()
}

/// The committed records of `topic`, once `expected` of them are readable, within [`BOUND`].
async fn records(topic: &str, expected: usize) -> Vec<TailRecord> {
    let tail = KrafkaPolicyLogTail::new(settings(topic));
    let read = tokio::time::timeout(BOUND, async {
        loop {
            if let Ok(records) = tail.read_range(0, 1_000).await
                && records.len() >= expected
            {
                return records;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    tail.close().await;
    drop(tail);
    read.expect("the published records never became readable")
}

/// How often each `(key, version, relay epoch)` was appended.
fn appended(records: &[TailRecord]) -> BTreeMap<(String, i64, i64), usize> {
    let mut counts = BTreeMap::new();
    for record in records {
        counts
            .entry((
                record.key.clone(),
                record.version.value(),
                record.relay_epoch.value(),
            ))
            .and_modify(|count: &mut usize| *count = count.saturating_add(1))
            .or_insert(1);
    }
    counts
}

fn stale_record(topic: &str) -> PolicyLogRecord {
    let row = OutboxRow {
        id: UuidV7Generator.generate(),
        kind: OutboxKind::State,
        topic: topic.to_owned(),
        record_key: "role/stale".to_owned(),
        payload: Some("{}".to_owned()),
        policy_version: PolicyVersion::new(9).unwrap(),
        seq: Some(1),
        count: Some(1),
        digest_after: Some(PolicyDigestValue::ZERO),
        log_epoch: LogEpoch::new(0).unwrap(),
        event_type: None,
    };
    PolicyLogRecord::of(&row, RelayEpoch::new(1).unwrap())
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_quiet_leader_keeps_the_lease_and_the_epoch_while_the_other_replica_follows(
    pool: PgPool,
) {
    let topic = unique_topic();
    let id = format!("iam-it-relay-{}", UuidV7Generator.generate());
    let first = Replica::new(&pool, &topic, &id);
    let second = Replica::new(&pool, &topic, &id);
    assert_eq!(first.batch().await, BatchOutcome::Committed);
    let epoch = relay_epoch(&pool).await;

    for _ in 0..20 {
        assert_eq!(second.batch().await, BatchOutcome::Skipped);
        assert_eq!(first.batch().await, BatchOutcome::Committed);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(epoch, 1);
    assert_eq!(relay_epoch(&pool).await, epoch);
    assert!(first.leads());
    assert!(!second.leads());
    drop((first, second));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_takeover_after_the_leader_stopped_bumps_the_epoch_once_fences_it_and_publishes_no_row_twice(
    pool: PgPool,
) {
    let topic = unique_topic();
    create_topic(&topic).await;
    let id = format!("iam-it-relay-{}", UuidV7Generator.generate());
    let first = Replica::new(&pool, &topic, &id);
    let second = Replica::new(&pool, &topic, &id);
    let alpha = state_row(&pool, &topic, "role/alpha", 1).await;
    let beta = state_row(&pool, &topic, "role/beta", 2).await;
    assert_eq!(first.batch().await, BatchOutcome::Committed);
    assert_eq!(second.batch().await, BatchOutcome::Skipped);
    let waiting = state_row(&pool, &topic, "role/alpha", 3).await;

    first.lease.release_lease().await.unwrap();
    assert_eq!(second.batch_once_free().await, BatchOutcome::Committed);
    assert_eq!(second.batch().await, BatchOutcome::Committed);

    assert_eq!(relay_epoch(&pool).await, 2);
    assert!(second.leads());
    let stale = first.producer.publish(&[stale_record(&topic)]).await;
    assert!(matches!(stale, Err(PolicyLogError::Fenced(_))), "{stale:?}");
    let late_mark = PgOutboxStore::new(pool.clone())
        .mark_published(
            &[PublishedRow {
                id: waiting,
                offset: 0,
            }],
            RelayEpoch::new(1).unwrap(),
            SystemClock.now(),
        )
        .await;
    assert!(matches!(late_mark, Err(RepositoryError::Conflict)));
    assert_eq!(first.batch().await, BatchOutcome::Skipped);
    drop((first, second));
    let marked = marks(&pool).await;
    assert_eq!(marked[&alpha], Some(1));
    assert_eq!(marked[&waiting], Some(2));
    // The latest published state of `role/beta` is published again under the new epoch; the
    // waiting row of `role/alpha` replaces its older state and is sent once, by the normal flow.
    let counts = appended(&records(&topic, 4).await);
    let expected: BTreeMap<(String, i64, i64), usize> = [
        (("role/alpha".to_owned(), 1, 1), 1),
        (("role/beta".to_owned(), 2, 1), 1),
        (("role/beta".to_owned(), 2, 2), 1),
        (("role/alpha".to_owned(), 3, 2), 1),
    ]
    .into_iter()
    .collect();
    assert_eq!(counts, expected);
    assert_eq!(marked[&beta], Some(2));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_replica_that_leads_again_after_the_other_one_bumps_the_epoch_once_more(pool: PgPool) {
    let topic = unique_topic();
    create_topic(&topic).await;
    let id = format!("iam-it-relay-{}", UuidV7Generator.generate());
    let first = Replica::new(&pool, &topic, &id);
    let second = Replica::new(&pool, &topic, &id);
    state_row(&pool, &topic, "role/alpha", 1).await;
    assert_eq!(first.batch().await, BatchOutcome::Committed);

    first.lease.release_lease().await.unwrap();
    state_row(&pool, &topic, "role/beta", 2).await;
    assert_eq!(second.batch_once_free().await, BatchOutcome::Committed);
    second.lease.release_lease().await.unwrap();
    state_row(&pool, &topic, "role/gamma", 3).await;
    // The first batch of the returning replica meets its own session, which the second replica
    // fenced; the next one finishes the takeover under the same epoch.
    first.batch_once_free().await;
    assert_eq!(first.batch().await, BatchOutcome::Committed);
    drop((first, second));

    assert_eq!(relay_epoch(&pool).await, 3);
    let marked = marks(&pool).await;
    assert!(marked.values().all(|epoch| *epoch == Some(3)), "{marked:?}");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_failover_of_the_database_costs_the_leader_a_batch_and_loses_and_repeats_no_row(
    pool: PgPool,
) {
    let topic = unique_topic();
    create_topic(&topic).await;
    let id = format!("iam-it-relay-{}", UuidV7Generator.generate());
    let replica = Replica::new(&pool, &topic, &id);
    let published = state_row(&pool, &topic, "role/alpha", 1).await;
    assert_eq!(replica.batch().await, BatchOutcome::Committed);
    let waiting = state_row(&pool, &topic, "role/alpha", 2).await;

    // A primary that goes away ends every session at once.
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
        WHERE datname = current_database() AND pid <> pg_backend_pid()",
    )
    .execute(&pool)
    .await
    .unwrap();
    // The batch that meets the dead session writes nothing.
    assert_ne!(replica.batch().await, BatchOutcome::Committed);
    let mut outcome = BatchOutcome::Skipped;
    for _attempt in 0..100 {
        outcome = replica.batch().await;
        if outcome == BatchOutcome::Committed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(outcome, BatchOutcome::Committed);
    assert_eq!(replica.batch().await, BatchOutcome::Committed);

    assert!(replica.leads());
    drop(replica);
    let marked = marks(&pool).await;
    assert!(marked[&published].is_some());
    assert!(marked[&waiting].is_some());
    let counts = appended(&records(&topic, 2).await);
    for version in [1, 2] {
        let copies: usize = counts
            .iter()
            .filter(|((_key, appended, _epoch), _count)| *appended == version)
            .map(|(_record, count)| *count)
            .sum();
        assert_eq!(copies, 1, "{counts:?}");
    }
}
