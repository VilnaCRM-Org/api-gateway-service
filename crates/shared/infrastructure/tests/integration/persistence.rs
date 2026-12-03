use std::time::Duration;

use shared_infrastructure::persistence::{
    MIGRATOR, POOL_MAX_LIFETIME, PostgresSettings, WARM_CONNECTIONS, connect_lazy,
};
use sqlx::pool::PoolConnection;
use sqlx::postgres::PgConnection;
use sqlx::types::time::OffsetDateTime;
use sqlx::{Connection as _, PgPool, Postgres, Row as _};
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

/// How long a condition of the pool may take to hold: the background tasks of sqlx (the return of
/// a connection, the reaper, the reopening of the warm floor) run on the runtime of the test.
const SETTLE: Duration = Duration::from_secs(5);

/// Waits until `holds` is true of the pool, at most [`SETTLE`]; panics with `what` otherwise.
async fn settled(pool: &PgPool, what: &str, holds: impl Fn(&PgPool) -> bool) {
    settled_within(pool, what, SETTLE, holds).await;
}

/// Waits until `holds` is true of the pool, at most `within`; panics with `what` otherwise.
async fn settled_within(
    pool: &PgPool,
    what: &str,
    within: Duration,
    holds: impl Fn(&PgPool) -> bool,
) {
    let started = Instant::now();
    while !holds(pool) {
        assert!(
            started.elapsed() < within,
            "{what} did not hold within {within:?}: {} open, {} idle",
            pool.size(),
            pool.num_idle()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Every connection of the pool went back to it or was closed, and no connection is being opened.
fn returned(pool: &PgPool) -> bool {
    usize::try_from(pool.size()).is_ok_and(|size| size == pool.num_idle())
}

/// The server process behind `connection`.
async fn backend(connection: &mut PoolConnection<Postgres>) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut **connection)
        .await
        .unwrap()
}

/// The server processes behind the idle connections of the pool, which it takes without opening
/// one and gives back afterwards.
async fn idle_backends(pool: &PgPool) -> Vec<i32> {
    let mut idle = Vec::new();
    while let Some(connection) = pool.try_acquire() {
        idle.push(connection);
    }
    let mut backends = Vec::new();
    for connection in &mut idle {
        backends.push(backend(connection).await);
    }
    backends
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
    let mut opened = Vec::new();
    for connection in &mut together {
        opened.push(backend(connection).await);
    }

    tokio::time::sleep(lifetime.saturating_mul(2)).await;
    drop(together);
    settled(&pool, "the return of the connections", returned).await;

    let kept = idle_backends(&pool)
        .await
        .into_iter()
        .filter(|pid| opened.contains(pid))
        .count();
    assert!(
        kept >= usize::try_from(TOGETHER - 1).unwrap(),
        "only {kept} of {TOGETHER} connections stayed open after they went back together"
    );
}

/// How many times the time of one renewal pass the lifetime of the renewal test is.
const RENEWAL_MARGIN: u32 = 4;

/// Shortest lifetime of the renewal test.
const SHORTEST_RENEWAL_LIFETIME: Duration = Duration::from_millis(300);

/// How long this host takes for one renewal pass of the reaper: [`WARM_CONNECTIONS`] connections
/// opened and closed one after the other, without a pool, so that nothing is reopened beside them.
async fn renewal_pass(settings: &PostgresSettings) -> Duration {
    let started = Instant::now();
    for _ in 0..WARM_CONNECTIONS {
        let connection = PgConnection::connect(&settings.url).await.unwrap();
        connection.close().await.unwrap();
    }
    started.elapsed()
}

/// The pool keeps [`WARM_CONNECTIONS`] open while it is quiet, not every connection it opened: the
/// reaper closes an idle connection above the floor without opening another, and it reopens the
/// connections of the floor one at a time, so the floor is never short of more than one connection
/// (FR-9 of #23 and the audit of #23).
///
/// The reaper of sqlx 0.9 (`spawn_maintenance_tasks` of `sqlx-core/src/pool/inner.rs`) runs once
/// per lifetime; in a pass it takes the idle connections one by one, closes an expired one and
/// awaits `min_connections_maintenance` before it takes the next, so the replacement is open first.
/// That replacement must be open by the start of the next pass (`deadline_as_timeout` of
/// `connect`): a pass that runs past it closes the remaining expired connections without replacing
/// them until the next pass, and the floor is then short of several. With the 30-minute lifetime
/// of production a pass, a few connections opened in milliseconds, never runs that long, but a
/// lifetime of a few hundred milliseconds on a loaded runner did, so the test gives each pass
/// [`RENEWAL_MARGIN`] times what one takes on this host.
#[tokio::test]
async fn a_quiet_pool_shrinks_to_its_warm_floor_and_renews_it_one_connection_at_a_time() {
    let defaults = support::postgres_settings();
    let pass = renewal_pass(&defaults).await;
    let lifetime = pass
        .saturating_mul(RENEWAL_MARGIN)
        .max(SHORTEST_RENEWAL_LIFETIME);
    let settings = PostgresSettings {
        max_connections: 10,
        max_lifetime: lifetime,
        ..defaults
    };
    let floor = usize::try_from(WARM_CONNECTIONS).unwrap();
    // The reaper acts once per lifetime: a condition it brings about holds within two of them.
    let reaped = SETTLE.saturating_add(lifetime.saturating_mul(2));
    let pool = connect_lazy(&settings).unwrap();
    let mut busy = Vec::new();
    for _ in 0..settings.max_connections {
        busy.push(acquire_patiently(&pool).await.unwrap());
    }
    drop(busy);
    settled(&pool, "the return of the connections", returned).await;

    settled_within(&pool, "the shrinking to the warm floor", reaped, |pool| {
        returned(pool) && pool.num_idle() == floor
    })
    .await;
    let before = idle_backends(&pool).await;
    settled_within(&pool, "the return of the warm floor", reaped, |pool| {
        returned(pool) && pool.num_idle() >= floor
    })
    .await;
    let watched = Instant::now();
    let mut fewest = floor;
    while watched.elapsed() < lifetime.saturating_mul(4) {
        fewest = fewest.min(pool.num_idle());
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    // A floor connection can be in renewal at any moment: wait until the floor is whole again.
    settled_within(&pool, "the renewal of the warm floor", reaped, |pool| {
        returned(pool) && pool.num_idle() == floor
    })
    .await;
    let after = idle_backends(&pool).await;

    assert_eq!(before.len(), floor);
    assert!(
        fewest >= floor.saturating_sub(1),
        "the warm floor of {floor} was down to {fewest} idle connections (lifetime {lifetime:?}, \
         renewal pass {pass:?})"
    );
    assert_eq!(after.len(), floor);
    assert!(
        after.iter().all(|pid| !before.contains(pid)),
        "the warm floor was not renewed: {before:?} then {after:?}"
    );
}

/// How long the database stays unreachable in the outage test: long enough for the connection
/// attempts of the pool to back off several times (10 ms, doubling), and ended just after an
/// attempt, so the next one is about 4 seconds away, longer than the acquire timeout.
const OUTAGE: Duration = Duration::from_secs(6);

/// The connections a caller holds at once right after the outage in the outage test.
const AFTER_THE_OUTAGE: usize = 3;

/// A database outage that closed every connection of the pool does not keep the pool from serving
/// callers once the database is back (audit of #23). sqlx reopens the warm floor of the pool in
/// the background after every closed connection, and each of those tasks holds a permit of the
/// pool while it backs off between failed attempts (up to 60 s). With a floor equal to
/// `max_connections` every permit was held, and the pool answered `PoolTimedOut` until the next
/// attempt of a background task, 16 to 37 s after the database came back; with a floor below
/// `max_connections` a caller opens its own connection at once.
#[tokio::test]
async fn a_pool_whose_connections_closed_during_an_outage_serves_callers_once_the_database_is_back()
{
    let acquire_timeout = Duration::from_secs(2);
    let settings = PostgresSettings {
        max_connections: 10,
        acquire_timeout,
        ..support::postgres_settings()
    };
    let pool = connect_lazy(&settings).unwrap();
    let reachable = pool.connect_options();
    let mut held = Vec::new();
    for _ in 0..settings.max_connections {
        held.push(acquire_patiently(&pool).await.unwrap());
    }

    pool.set_connect_options((*reachable).clone().port(1));
    for connection in held {
        connection.close().await.unwrap();
    }
    tokio::time::sleep(OUTAGE).await;
    pool.set_connect_options((*reachable).clone());
    let back = Instant::now();
    let first = pool.acquire().await;
    let waited = back.elapsed();
    let mut beside = Vec::new();
    for _ in 1..AFTER_THE_OUTAGE {
        beside.push(pool.acquire().await);
    }

    assert!(
        first.is_ok(),
        "the first acquire after the outage failed after {waited:?}: {first:?}"
    );
    assert!(waited < acquire_timeout, "{waited:?}");
    assert!(beside.iter().all(Result::is_ok), "{beside:?}");
}

mod statements;
