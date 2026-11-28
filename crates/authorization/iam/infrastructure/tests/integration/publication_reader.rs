//! `PgPublicationReader`: the newest published `__head` row and the oldest unpublished row.

use iam_domain::{OutboxStore as _, PolicyVersion, PublicationReader as _, PublishedRow};
use iam_infrastructure::{PgOutboxStore, PgPublicationReader};
use shared_domain::Uuid;
use sqlx::PgPool;
use sqlx::types::Uuid as SqlUuid;
use sqlx::types::time::OffsetDateTime;

const fn id(n: u128) -> SqlUuid {
    SqlUuid::from_u128(0x0190_f2a8_7b3c_7d4e_8f10_0000_0000_0000 | n)
}

/// Inserts the `__head` row of `version`, written `age_seconds` ago.
async fn head_row(pool: &PgPool, id: SqlUuid, version: i64, age_seconds: i32) {
    sqlx::query(
        "INSERT INTO iam_outbox (id, kind, topic, record_key, payload, policy_version, seq, count,
            digest_after, log_epoch, occurred_at)
        VALUES ($1, 'state', 'iam.policy.state.v1', '__head', '{}', $2, 1, 1,
            decode(repeat('00', 16), 'hex'), 0, now() - make_interval(secs => $3))",
    )
    .bind(id)
    .bind(version)
    .bind(f64::from(age_seconds))
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_empty_outbox_has_no_head_and_no_unpublished_row(pool: PgPool) {
    let publication = PgPublicationReader::new(pool).publication().await.unwrap();

    assert_eq!(publication.head, None);
    assert_eq!(publication.oldest_unpublished_at, None);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_newest_published_head_and_the_oldest_unpublished_row_are_read(pool: PgPool) {
    head_row(&pool, id(1), 1, 60).await;
    head_row(&pool, id(2), 2, 30).await;
    head_row(&pool, id(3), 3, 10).await;
    let outbox = PgOutboxStore::new(pool.clone());
    let epoch = outbox.current_relay_epoch().await.unwrap();
    let published = [(id(1), 10), (id(2), 11)].map(|(row, offset)| PublishedRow {
        id: Uuid::from_uuid(row),
        offset,
    });
    outbox
        .mark_published(&published, epoch, std::time::SystemTime::UNIX_EPOCH)
        .await
        .unwrap();

    let publication = PgPublicationReader::new(pool.clone())
        .publication()
        .await
        .unwrap();

    let head = publication.head.unwrap();
    assert_eq!(head.version, PolicyVersion::new(2).unwrap());
    assert_eq!(head.offset, 11);
    let (occurred_at,): (OffsetDateTime,) =
        sqlx::query_as("SELECT occurred_at FROM iam_outbox WHERE id = $1")
            .bind(id(3))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        publication.oldest_unpublished_at,
        Some(std::time::SystemTime::from(occurred_at))
    );
}
