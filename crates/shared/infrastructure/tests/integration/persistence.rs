use std::time::Duration;

use shared_infrastructure::persistence::{
    MIGRATOR, POOL_MAX_LIFETIME, PostgresSettings, connect_lazy,
};
use sqlx::pool::PoolConnection;
use sqlx::types::time::OffsetDateTime;
use sqlx::{PgPool, Postgres, Row as _};
use tokio::time::Instant;

use crate::support;

const COLUMNS: &str = "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text, \
    ordinal_position::text FROM information_schema.columns \
    WHERE table_schema = current_schema() AND table_name <> '_sqlx_migrations' \
    ORDER BY table_name, ordinal_position";

const CONSTRAINTS: &str = "SELECT conrelid::regclass::text, conname::text, contype::text, \
    pg_get_constraintdef(oid) FROM pg_constraint \
    WHERE connamespace = current_schema()::regnamespace AND conrelid <> '_sqlx_migrations'::regclass \
    ORDER BY conname";

type Catalog = (Vec<Vec<String>>, Vec<Vec<String>>);

async fn rows(pool: &PgPool, sql: &'static str) -> Vec<Vec<String>> {
    let rows = sqlx::query(sql).fetch_all(pool).await.unwrap();
    rows.iter()
        .map(|row| {
            (0..row.len())
                .map(|index| row.get::<String, _>(index))
                .collect()
        })
        .collect()
}

async fn catalog(pool: &PgPool) -> Catalog {
    (rows(pool, COLUMNS).await, rows(pool, CONSTRAINTS).await)
}

#[sqlx::test(migrations = false)]
async fn migrations_apply_revert_and_apply_again_to_the_same_catalog(pool: PgPool) {
    MIGRATOR.run(&pool).await.unwrap();
    let first = catalog(&pool).await;
    MIGRATOR.run(&pool).await.unwrap();
    let unchanged = catalog(&pool).await;
    MIGRATOR.undo(&pool, 0).await.unwrap();
    let reverted = catalog(&pool).await;
    MIGRATOR.run(&pool).await.unwrap();
    let second = catalog(&pool).await;

    assert_eq!(unchanged, first);
    assert_eq!(reverted, Catalog::default());
    assert_eq!(second, first);
}

#[tokio::test]
async fn a_lazy_pool_is_created_and_fails_a_query_within_the_acquire_timeout() {
    let settings = PostgresSettings {
        url: support::DEAD_DATABASE_URL.to_owned(),
        max_connections: 1,
        acquire_timeout: Duration::from_millis(500),
        statement_timeout: Duration::from_secs(5),
        max_lifetime: POOL_MAX_LIFETIME,
    };
    let started = Instant::now();

    let pool = connect_lazy(&settings).unwrap();
    let connections_after_creation = pool.size();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        sqlx::query("SELECT 1").execute(&pool),
    )
    .await
    .expect("the query must give up on its own");

    assert_eq!(connections_after_creation, 0);
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_millis(1500));
}

#[tokio::test]
async fn a_query_succeeds_against_the_real_database_and_connections_carry_the_statement_timeout() {
    let settings = PostgresSettings {
        statement_timeout: Duration::from_millis(1500),
        ..support::postgres_settings()
    };
    let pool = connect_lazy(&settings).unwrap();

    let one: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert_eq!(one, 1);
    assert_eq!(timeout, "1500ms");
}

#[tokio::test]
async fn an_out_of_range_statement_timeout_is_kept_within_what_the_server_accepts() {
    let tiny = PostgresSettings {
        statement_timeout: Duration::ZERO,
        ..support::postgres_settings()
    };
    let huge = PostgresSettings {
        statement_timeout: Duration::from_hours(60 * 24),
        ..support::postgres_settings()
    };

    let mut shown = Vec::new();
    for settings in [tiny, huge] {
        let pool = connect_lazy(&settings).unwrap();
        let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&pool)
            .await
            .unwrap();
        shown.push(timeout);
    }

    assert_eq!(shown, ["1ms", "24d"]);
}

#[tokio::test]
async fn a_statement_longer_than_the_statement_timeout_is_cancelled() {
    let settings = PostgresSettings {
        statement_timeout: Duration::from_millis(200),
        ..support::postgres_settings()
    };
    let pool = connect_lazy(&settings).unwrap();

    let result = sqlx::query("SELECT pg_sleep(3)").execute(&pool).await;

    assert!(result.is_err());
}

/// How long a connection may take to become available when the database is up.
const PATIENCE: Duration = Duration::from_secs(30);

/// Acquires a connection and tries again after every pool timeout until `PATIENCE` has passed.
///
/// The acquire timeout also covers opening a connection (TCP, authentication), so a short one can
/// expire on a loaded machine although the database is fine. The last error is returned when the
/// database does not give a connection within `PATIENCE`.
async fn acquire_patiently(pool: &PgPool) -> Result<PoolConnection<Postgres>, sqlx::Error> {
    let started = Instant::now();
    loop {
        match pool.acquire().await {
            Err(sqlx::Error::PoolTimedOut) if started.elapsed() < PATIENCE => {}
            outcome => return outcome,
        }
    }
}

#[tokio::test]
async fn the_pool_never_holds_more_connections_than_max_connections() {
    let acquire_timeout = Duration::from_millis(300);
    let settings = PostgresSettings {
        max_connections: 1,
        acquire_timeout,
        ..support::postgres_settings()
    };
    let pool = connect_lazy(&settings).unwrap();

    let held = acquire_patiently(&pool)
        .await
        .expect("the database must give the first connection within 30 s");
    let started = Instant::now();
    let second = pool.acquire().await;
    let waited = started.elapsed();
    drop(held);
    let third = acquire_patiently(&pool).await;

    assert!(matches!(second, Err(sqlx::Error::PoolTimedOut)));
    assert!(waited >= acquire_timeout, "{waited:?}");
    assert!(third.is_ok());
}

/// The connections the revocation path of IAM holds at once: the apply transaction of the User
/// service consumer, and the batch transaction of the outbox relay with one query of the batch
/// beside it.
const PATH_CONNECTIONS: u32 = 3;

/// The connections opened together in the retirement test.
const TOGETHER: u32 = 4;

/// The lifetime of a connection in the idle test: short, so that the test ages every connection
/// out several times.
const SHORT_LIFETIME: Duration = Duration::from_secs(1);

/// The backend start of the server process behind `connection` and whether it is later than
/// `since`.
async fn opened_after(connection: &mut PoolConnection<Postgres>, since: OffsetDateTime) -> bool {
    sqlx::query_scalar(
        "SELECT backend_start > $1 FROM pg_stat_activity WHERE pid = pg_backend_pid()",
    )
    .bind(since)
    .fetch_one(&mut **connection)
    .await
    .unwrap()
}

/// FR-9 of #23: after a quiet period in which every connection reached its lifetime, the pool still
/// holds an idle connection for every connection that the revocation path holds at once, so none of
/// them is opened on the path. With a warm floor of one connection the pool was down to that one
/// after the idle, and the path opened the others itself (TCP, SCRAM authentication and the start of
/// a server process), which took 200 to 430 ms on the CI runner.
#[tokio::test]
async fn a_quiet_pool_whose_connections_reached_their_lifetime_serves_the_path_without_connecting()
{
    let settings = PostgresSettings {
        max_connections: 10,
        max_lifetime: SHORT_LIFETIME,
        ..support::postgres_settings()
    };
    let pool = connect_lazy(&settings).unwrap();
    let mut warm = Vec::new();
    for _ in 0..PATH_CONNECTIONS {
        warm.push(acquire_patiently(&pool).await.unwrap());
    }
    drop(warm);

    tokio::time::sleep(SHORT_LIFETIME.saturating_mul(4)).await;
    let observer = support::postgres_settings();
    let since: OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&connect_lazy(&observer).unwrap())
        .await
        .unwrap();
    let mut path = Vec::new();
    for _ in 0..PATH_CONNECTIONS {
        path.push(acquire_patiently(&pool).await.unwrap());
    }
    let mut opened_on_the_path = 0;
    for connection in &mut path {
        if opened_after(connection, since).await {
            opened_on_the_path += 1;
        }
    }

    assert_eq!(
        opened_on_the_path, 0,
        "the path opened {opened_on_the_path} of its {PATH_CONNECTIONS} connections after the idle"
    );
}

/// FR-9 of #23: connections opened together reach their lifetime together, and when they go back
/// to the pool together only one of them retires; the others stay idle and retire at later
/// returns, so the pool never waits for several replacements at once. sqlx's own lifetime closed
/// all of them at their return and left the pool without an idle connection until the
/// replacements were open.
#[tokio::test]
async fn connections_that_reached_their_lifetime_together_retire_one_at_a_time() {
    let lifetime = Duration::from_millis(300);
    let settings = PostgresSettings {
        max_connections: 10,
        max_lifetime: lifetime,
        ..support::postgres_settings()
    };
    let pool = connect_lazy(&settings).unwrap();
    let mut together = Vec::new();
    for _ in 0..TOGETHER {
        together.push(acquire_patiently(&pool).await.unwrap());
    }

    tokio::time::sleep(lifetime.saturating_mul(2)).await;
    drop(together);
    tokio::time::sleep(Duration::from_millis(20)).await;

    let idle = pool.num_idle();
    assert!(
        idle >= usize::try_from(TOGETHER - 1).unwrap(),
        "only {idle} of {TOGETHER} connections were idle after they went back together"
    );
}
