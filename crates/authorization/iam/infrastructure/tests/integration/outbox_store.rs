//! `PgOutboxStore`: the claim of the unpublished rows in order, the takeover of the relay with the
//! latest state of every key, the marks fenced by the relay epoch and the cleanup of old rows.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iam_domain::{OutboxKind, OutboxStore as _, PublishedRow, RelayEpoch, RepositoryError};
use iam_infrastructure::PgOutboxStore;
use shared_domain::Uuid;
use sqlx::types::Uuid as SqlUuid;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Row as _};

const NOW: u64 = 1_700_000_000;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

/// A row id that is unique within the test.
fn id(number: u128) -> SqlUuid {
    SqlUuid::from_u128(
        0x0190_f2a8_7b3c_7d4e_8f10_0000_0000_0000_u128
            .checked_add(number)
            .unwrap(),
    )
}

/// Inserts a state row of `key` in `version` at position `seq` of `count`.
async fn state_row(pool: &PgPool, number: u128, key: &str, version: i64, seq: i32) {
    sqlx::query(
        "INSERT INTO iam_outbox (id, kind, topic, record_key, payload, policy_version, seq, count,
            digest_after, log_epoch, occurred_at)
        VALUES ($1, 'state', 'iam.policy.state.v1', $2, $3, $4, $5, 9, decode(repeat('00', 16), 'hex'),
            0, now())",
    )
    .bind(id(number))
    .bind(key)
    .bind(if key == "role/gone" { None } else { Some("{}") })
    .bind(version)
    .bind(seq)
    .execute(pool)
    .await
    .unwrap();
}

/// Inserts an event row of `version`.
async fn event_row(pool: &PgPool, number: u128, version: i64) {
    sqlx::query(
        "INSERT INTO iam_outbox (id, kind, topic, record_key, payload, policy_version, log_epoch,
            event_type, aggregate_id, occurred_at)
        VALUES ($1, 'event', 'iam.events.v1', 'aggregate', '{}', $2, 0, 'iam.role.created',
            'aggregate', now())",
    )
    .bind(id(number))
    .bind(version)
    .execute(pool)
    .await
    .unwrap();
}

async fn published_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM iam_outbox WHERE published_at IS NOT NULL")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn published(number: u128, offset: i64) -> PublishedRow {
    PublishedRow {
        id: Uuid::from_uuid(id(number)),
        offset,
    }
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn unpublished_rows_come_in_version_and_sequence_order_with_events_after_their_state(
    pool: PgPool,
) {
    event_row(&pool, 1, 2).await;
    state_row(&pool, 2, "role/b", 2, 2).await;
    state_row(&pool, 3, "role/a", 2, 1).await;
    state_row(&pool, 4, "role/c", 1, 1).await;
    let store = PgOutboxStore::new(pool);

    let claimed = store.claim_unpublished(10).await.unwrap();

    let keys: Vec<_> = claimed.iter().map(|row| row.record_key.as_str()).collect();
    assert_eq!(keys, ["role/c", "role/a", "role/b", "aggregate"]);
    assert_eq!(claimed[1].kind, OutboxKind::State);
    assert_eq!(claimed[1].seq, Some(1));
    assert_eq!(claimed[1].count, Some(9));
    assert_eq!(claimed[3].kind, OutboxKind::Event);
    assert_eq!(claimed[3].event_type.as_deref(), Some("iam.role.created"));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_claim_stops_at_the_limit_and_skips_published_rows(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    state_row(&pool, 2, "role/b", 1, 2).await;
    state_row(&pool, 3, "role/c", 1, 3).await;
    let store = PgOutboxStore::new(pool);
    store
        .mark_published(
            &[published(1, 0)],
            store.current_relay_epoch().await.unwrap(),
            at(NOW),
        )
        .await
        .unwrap();

    let claimed = store.claim_unpublished(1).await.unwrap();

    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].record_key, "role/b");
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn marking_stores_the_offset_the_time_and_the_epoch(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    let store = PgOutboxStore::new(pool.clone());
    let epoch = store.current_relay_epoch().await.unwrap();

    store
        .mark_published(&[published(1, 42)], epoch, at(NOW))
        .await
        .unwrap();

    let row = sqlx::query(
        "SELECT published_at, published_offset, relay_epoch FROM iam_outbox WHERE id = $1",
    )
    .bind(id(1))
    .fetch_one(&pool)
    .await
    .unwrap();
    let published_at: OffsetDateTime = row.get("published_at");
    assert_eq!(SystemTime::from(published_at), at(NOW));
    assert_eq!(row.get::<i64, _>("published_offset"), 42);
    assert_eq!(row.get::<i64, _>("relay_epoch"), epoch.value());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_relay_that_was_replaced_marks_nothing(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    let store = PgOutboxStore::new(pool.clone());
    let stale = store.current_relay_epoch().await.unwrap();
    store.take_over_relay().await.unwrap();

    let marked = store
        .mark_published(&[published(1, 0)], stale, at(NOW))
        .await;

    assert!(matches!(marked, Err(RepositoryError::Conflict)));
    assert_eq!(published_count(&pool).await, 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_takeover_increments_the_epoch_and_returns_the_latest_published_state_of_every_key(
    pool: PgPool,
) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    state_row(&pool, 2, "role/a", 2, 1).await;
    state_row(&pool, 3, "role/gone", 1, 2).await;
    state_row(&pool, 4, "role/b", 3, 1).await;
    event_row(&pool, 5, 3).await;
    let store = PgOutboxStore::new(pool);
    let epoch = store.current_relay_epoch().await.unwrap();
    store
        .mark_published(
            &[published(1, 0), published(2, 1), published(3, 2)],
            epoch,
            at(NOW),
        )
        .await
        .unwrap();

    let takeover = store.take_over_relay().await.unwrap();

    assert_eq!(
        takeover.epoch,
        RelayEpoch::new(epoch.value().checked_add(1).unwrap()).unwrap()
    );
    let keys: Vec<_> = takeover
        .republish
        .iter()
        .map(|row| (row.record_key.as_str(), row.policy_version.value()))
        .collect();
    assert_eq!(keys, [("role/gone", 1), ("role/a", 2)]);
    assert_eq!(takeover.republish[0].payload, None);
    assert_eq!(store.current_relay_epoch().await.unwrap(), takeover.epoch);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn republished_rows_can_be_marked_again_under_the_new_epoch(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    let store = PgOutboxStore::new(pool.clone());
    let first = store.current_relay_epoch().await.unwrap();
    store
        .mark_published(&[published(1, 0)], first, at(NOW))
        .await
        .unwrap();
    let takeover = store.take_over_relay().await.unwrap();

    store
        .mark_published(&[published(1, 7)], takeover.epoch, at(NOW + 1))
        .await
        .unwrap();

    let row = sqlx::query("SELECT published_offset, relay_epoch FROM iam_outbox WHERE id = $1")
        .bind(id(1))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.get::<i64, _>("published_offset"), 7);
    assert_eq!(row.get::<i64, _>("relay_epoch"), takeover.epoch.value());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn only_rows_published_before_the_cut_off_are_deleted(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    state_row(&pool, 2, "role/b", 1, 2).await;
    state_row(&pool, 3, "role/c", 1, 3).await;
    let store = PgOutboxStore::new(pool.clone());
    let epoch = store.current_relay_epoch().await.unwrap();
    store
        .mark_published(&[published(1, 0)], epoch, at(NOW - 100))
        .await
        .unwrap();
    store
        .mark_published(&[published(2, 1)], epoch, at(NOW))
        .await
        .unwrap();

    let deleted = store
        .delete_published_before(at(NOW - 10), 100)
        .await
        .unwrap();

    assert_eq!(deleted, 1);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM iam_outbox")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 2);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_cleanup_deletes_a_bounded_chunk_of_the_oldest_published_rows(pool: PgPool) {
    for number in 1..=5 {
        state_row(&pool, number, &format!("role/{number}"), 1, 1).await;
    }
    let store = PgOutboxStore::new(pool.clone());
    let epoch = store.current_relay_epoch().await.unwrap();
    for number in 1..=5_u64 {
        store
            .mark_published(
                &[published(u128::from(number), 0)],
                epoch,
                at(NOW.saturating_sub(100).saturating_add(number)),
            )
            .await
            .unwrap();
    }

    let first = store.delete_published_before(at(NOW), 3).await.unwrap();
    let left: Vec<SqlUuid> = sqlx::query_scalar("SELECT id FROM iam_outbox ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    let second = store.delete_published_before(at(NOW), 3).await.unwrap();

    assert_eq!((first, second), (3, 2));
    assert_eq!(left, vec![id(4), id(5)]);
    assert_eq!(published_count(&pool).await, 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_cleanup_finds_its_rows_through_the_published_at_index(pool: PgPool) {
    let mut connection = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *connection)
        .await
        .unwrap();

    let plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN SELECT id FROM iam_outbox
        WHERE published_at IS NOT NULL AND published_at < now()
        ORDER BY published_at LIMIT 5000",
    )
    .fetch_all(&mut *connection)
    .await
    .unwrap();

    assert!(
        plan.iter()
            .any(|line| line.contains("iam_outbox_published_at_idx")),
        "{plan:?}"
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_marks_and_the_epoch_do_not_wait_for_a_batch_that_holds_the_policy_epoch(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    let store = PgOutboxStore::new(pool.clone());
    let epoch = store.current_relay_epoch().await.unwrap();
    let mut batch = pool.begin().await.unwrap();
    sqlx::query("SELECT version FROM iam_policy_epoch WHERE id = 1 FOR UPDATE")
        .execute(&mut *batch)
        .await
        .unwrap();

    let read = tokio::time::timeout(Duration::from_secs(2), store.current_relay_epoch()).await;
    let marked = tokio::time::timeout(
        Duration::from_secs(2),
        store.mark_published(&[published(1, 0)], epoch, at(NOW)),
    )
    .await;
    batch.rollback().await.unwrap();

    assert_eq!(read.unwrap().unwrap(), epoch);
    assert!(matches!(marked, Ok(Ok(()))), "{marked:?}");
    assert_eq!(published_count(&pool).await, 1);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_epoch_moved_in_the_policy_epoch_row_by_an_older_release_fences_the_marks(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    let store = PgOutboxStore::new(pool.clone());
    let epoch = store.take_over_relay().await.unwrap().epoch;

    sqlx::query("UPDATE iam_policy_epoch SET relay_epoch = relay_epoch + 1 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(
        store.current_relay_epoch().await.unwrap().value(),
        epoch.value().checked_add(1).unwrap()
    );
    assert!(matches!(
        store
            .mark_published(&[published(1, 0)], epoch, at(NOW))
            .await,
        Err(RepositoryError::Conflict)
    ));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_change_of_the_policy_epoch_that_leaves_the_relay_epoch_does_not_touch_it(pool: PgPool) {
    let store = PgOutboxStore::new(pool.clone());
    let epoch = store.take_over_relay().await.unwrap().epoch;

    sqlx::query("UPDATE iam_policy_epoch SET version = version + 1, relay_epoch = relay_epoch")
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(store.current_relay_epoch().await.unwrap(), epoch);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_database_that_fails_is_an_unavailable_store(pool: PgPool) {
    let store = PgOutboxStore::new(pool.clone());
    pool.close().await;

    assert!(matches!(
        store.claim_unpublished(1).await,
        Err(RepositoryError::Unavailable(_))
    ));
    assert!(matches!(
        store.current_relay_epoch().await,
        Err(RepositoryError::Unavailable(_))
    ));
    assert!(matches!(
        store.take_over_relay().await,
        Err(RepositoryError::Unavailable(_))
    ));
    assert!(matches!(
        store.delete_published_before(at(NOW), 100).await,
        Err(RepositoryError::Unavailable(_))
    ));
    assert!(matches!(
        store
            .mark_published(&[], RelayEpoch::new(0).unwrap(), at(NOW))
            .await,
        Err(RepositoryError::Unavailable(_))
    ));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_oldest_unpublished_row_is_the_one_that_happened_first(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    state_row(&pool, 2, "role/b", 1, 2).await;
    sqlx::query("UPDATE iam_outbox SET occurred_at = $1 WHERE id = $2")
        .bind(OffsetDateTime::from_unix_timestamp(i64::try_from(NOW).unwrap()).unwrap())
        .bind(id(1))
        .execute(&pool)
        .await
        .unwrap();
    let store = PgOutboxStore::new(pool);
    let first = store.oldest_unpublished_at().await.unwrap();
    store
        .mark_published(
            &[published(1, 0)],
            store.current_relay_epoch().await.unwrap(),
            at(NOW),
        )
        .await
        .unwrap();

    let second = store.oldest_unpublished_at().await.unwrap();

    assert_eq!(first, Some(at(NOW)));
    assert!(second.unwrap() > at(NOW), "the second row happened later");
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_outbox_without_unpublished_rows_has_no_oldest_row(pool: PgPool) {
    state_row(&pool, 1, "role/a", 1, 1).await;
    let store = PgOutboxStore::new(pool);
    store
        .mark_published(
            &[published(1, 0)],
            store.current_relay_epoch().await.unwrap(),
            at(NOW),
        )
        .await
        .unwrap();

    assert_eq!(store.oldest_unpublished_at().await.unwrap(), None);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_takeover_that_cannot_read_a_published_state_row_leaves_the_relay_epoch(pool: PgPool) {
    sqlx::query("ALTER TABLE iam_outbox DROP CONSTRAINT iam_outbox_log_epoch_check")
        .execute(&pool)
        .await
        .unwrap();
    state_row(&pool, 1, "role/kept", 1, 1).await;
    sqlx::query(
        "UPDATE iam_outbox SET log_epoch = -1, published_at = now(), published_offset = 0,
            relay_epoch = 0",
    )
    .execute(&pool)
    .await
    .unwrap();
    let store = PgOutboxStore::new(pool);
    let before = store.current_relay_epoch().await.unwrap();

    let takeover = store.take_over_relay().await;

    assert!(matches!(takeover, Err(RepositoryError::Unavailable(_))));
    assert_eq!(store.current_relay_epoch().await.unwrap(), before);
}
