//! `PgLeaseLeadership` (FR-6 of #23): the replica that holds the lease leads every batch until it
//! loses the lease, a second replica stays a follower meanwhile, and a lease that ends with its
//! connection passes to the other replica at its next batch.

use std::time::Duration;

use iam_domain::{LeaderBatch, Leadership, SingletonLeadership, SingletonTask};
use iam_infrastructure::PgLeaseLeadership;
use shared_infrastructure::persistence::MIGRATOR;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use test_support::log::LogRecorder;
use tracing::Level;

const TASK: SingletonTask = SingletonTask::new("test-sticky", 7_201);
const LEASE: i64 = 7_202;

async fn led(leadership: &PgLeaseLeadership) -> Box<dyn LeaderBatch> {
    match leadership.begin(&TASK).await.unwrap() {
        Leadership::Leader(batch) => batch,
        Leadership::Follower => panic!("the batch must be led"),
    }
}

async fn follows(leadership: &PgLeaseLeadership) -> bool {
    matches!(leadership.begin(&TASK).await.unwrap(), Leadership::Follower)
}

/// Ends the backend that holds the session lock `LEASE` in the database of the test, as a lost
/// connection would; `pg_locks` lists the locks of every database.
async fn terminate_lease_backend(pool: &PgPool) {
    let ended: bool = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_locks
        WHERE locktype = 'advisory' AND objid = $1::bigint::oid AND objsubid = 1 AND granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .bind(LEASE)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(ended);
}

/// Waits until the server dropped the lease of the terminated backend.
async fn lease_freed(pool: &PgPool) {
    let freed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let held: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks
                WHERE locktype = 'advisory' AND objid = $1::bigint::oid AND objsubid = 1
                    AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
            )
            .bind(LEASE)
            .fetch_one(pool)
            .await
            .unwrap();
            if !held {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(freed.is_ok(), "the lease was never freed");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_holder_of_the_lease_leads_every_batch_and_the_other_replica_never_does(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool, LEASE);

    for _ in 0..20 {
        led(&first).await.commit().await.unwrap();
        assert!(follows(&second).await);
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_released_lease_passes_to_the_other_replica_at_its_next_batch(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();
    assert!(follows(&second).await);

    first.release_lease().await.unwrap();
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
    assert!(follows(&first).await);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn releasing_a_lease_that_was_never_taken_does_nothing(pool: PgPool) {
    let leadership = PgLeaseLeadership::new(pool, LEASE);

    leadership.release_lease().await.unwrap();

    led(&leadership).await.rollback().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_dropped_leadership_frees_the_lease(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();

    drop(first);
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_lease_ended_by_the_server_ends_the_leadership_at_the_next_batch(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();

    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;

    assert!(follows(&first).await);
    led(&second).await.commit().await.unwrap();
    assert!(follows(&first).await);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_follower_whose_lease_connection_ended_connects_again(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();
    assert!(follows(&second).await);
    let backend: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_stat_activity
        WHERE datname = current_database() AND pid <> pg_backend_pid()
            AND pid NOT IN (SELECT pid FROM pg_locks WHERE locktype = 'advisory')
            AND query LIKE 'SELECT pg_try_advisory_lock%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let ended: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(backend)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(ended);

    assert!(second.begin(&TASK).await.is_err());
    first.release_lease().await.unwrap();
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_batch_of_the_previous_holder_that_still_runs_makes_the_new_holder_skip(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool.clone(), LEASE);
    let running = led(&first).await;
    first.release_lease().await.unwrap();
    lease_freed(&pool).await;

    assert!(follows(&second).await);

    running.commit().await.unwrap();
    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_database_that_cannot_be_reached_fails_the_batch(pool: PgPool) {
    let options = (*pool.connect_options()).clone().port(1);
    let unreachable = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(200))
        .connect_lazy_with(options);
    let leadership = PgLeaseLeadership::new(unreachable, LEASE);

    assert!(leadership.begin(&TASK).await.is_err());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_lease_given_up_through_the_port_passes_to_the_other_replica(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    let second = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();

    SingletonLeadership::release(&first).await;
    lease_freed(&pool).await;

    led(&second).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn giving_up_a_lease_whose_connection_the_server_ended_still_frees_the_slot(pool: PgPool) {
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();
    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;

    SingletonLeadership::release(&first).await;

    led(&first).await.commit().await.unwrap();
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn taking_and_losing_the_lease_are_logged_with_its_key(pool: PgPool) {
    let (recorder, _guard) = LogRecorder::install();
    let first = PgLeaseLeadership::new(pool.clone(), LEASE);
    led(&first).await.commit().await.unwrap();
    led(&first).await.commit().await.unwrap();

    terminate_lease_backend(&pool).await;
    lease_freed(&pool).await;
    assert!(follows(&first).await);

    let lease_lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .filter(|line| line.message.contains("singleton lease"))
        .collect();
    let messages: Vec<_> = lease_lines
        .iter()
        .map(|line| line.message.as_str())
        .collect();
    assert_eq!(
        messages,
        [
            "this replica took the singleton lease",
            "this replica lost the singleton lease",
        ]
    );
    assert_eq!(lease_lines[0].level, Level::INFO);
    assert_eq!(lease_lines[1].level, Level::WARN);
    let key = LEASE.to_string();
    assert!(
        lease_lines
            .iter()
            .all(|line| line.field("lease_key") == Some(key.as_str()))
    );
}
