//! The statements that a retired connection hands to its replacement (FR-9 of #23).

use std::time::Duration;

use shared_infrastructure::persistence::{PostgresSettings, connect_lazy};
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres};

use super::{acquire_patiently, backend, returned, settled};
use crate::support;

/// The lifetime of a connection in these tests: short, so that a connection retires at its first
/// return after a pause.
const LIFETIME: Duration = Duration::from_millis(300);

/// A statement that the retiring connection prepares and its replacement must hold.
const REMEMBERED: &str = "SELECT $1::int8 + 1 AS remembered";

/// A statement on a temporary table, which a new session cannot prepare.
const ON_A_TEMPORARY_TABLE: &str = "SELECT count(*) FROM handed_over_scratch";

/// A pool of at most two connections whose connections retire after [`LIFETIME`].
fn short_lived_pool() -> PgPool {
    let settings = PostgresSettings {
        max_connections: 2,
        max_lifetime: LIFETIME,
        ..support::postgres_settings()
    };
    connect_lazy(&settings).unwrap()
}

/// The statements that the server process behind `connection` holds prepared, read without
/// preparing the reading statement itself.
async fn prepared(connection: &mut PoolConnection<Postgres>) -> Vec<String> {
    sqlx::query_scalar("SELECT statement FROM pg_prepared_statements WHERE NOT from_sql")
        .persistent(false)
        .fetch_all(&mut **connection)
        .await
        .unwrap()
}

/// Gives `connection` back after its lifetime, so that it retires, and takes the connection that
/// the pool holds afterwards; panics when that is the same server process.
async fn replacement_of(
    pool: &PgPool,
    connection: PoolConnection<Postgres>,
    retiring: i32,
) -> PoolConnection<Postgres> {
    tokio::time::sleep(LIFETIME.saturating_mul(2)).await;
    drop(connection);
    settled(pool, "the retirement of the connection", returned).await;
    let mut replacement = acquire_patiently(pool).await.unwrap();
    assert_ne!(
        backend(&mut replacement).await,
        retiring,
        "the connection did not retire"
    );
    replacement
}

/// FR-9 of #23: the replacement of a retired connection is opened in the background, and it
/// prepares the statements of the connection it replaces before the pool hands it out, so the
/// first query after a quiet period in which every connection was replaced pays no preparation of
/// its statements (the parse, the analysis against a cold catalog cache of the new server process,
/// and the round trip of sqlx's describe). Without it, the apply transaction of the User service
/// consumer took 36 to 74 ms instead of 11 to 18 ms after a 4 s idle with a 1 s lifetime.
#[tokio::test]
async fn the_replacement_of_a_retired_connection_holds_the_statements_it_prepared() {
    let pool = short_lived_pool();
    let mut connection = acquire_patiently(&pool).await.unwrap();
    let retiring = backend(&mut connection).await;
    let answer: i64 = sqlx::query_scalar(REMEMBERED)
        .bind(41_i64)
        .fetch_one(&mut *connection)
        .await
        .unwrap();

    let mut replacement = replacement_of(&pool, connection, retiring).await;
    let held = prepared(&mut replacement).await;
    let again: i64 = sqlx::query_scalar(REMEMBERED)
        .bind(41_i64)
        .fetch_one(&mut *replacement)
        .await
        .unwrap();

    assert_eq!(answer, 42);
    assert!(
        held.iter().any(|statement| statement == REMEMBERED),
        "the replacement holds {held:?}"
    );
    assert_eq!(
        again, 42,
        "the handed-over statement runs with its own types"
    );
}

/// A statement that the replacement cannot prepare (here one on a temporary table of the retired
/// session) is left out: the replacement still serves queries and holds the other statements.
#[tokio::test]
async fn a_statement_the_replacement_cannot_prepare_never_keeps_the_connection_from_the_pool() {
    let pool = short_lived_pool();
    let mut connection = acquire_patiently(&pool).await.unwrap();
    let retiring = backend(&mut connection).await;
    sqlx::query("CREATE TEMPORARY TABLE handed_over_scratch (id int8)")
        .execute(&mut *connection)
        .await
        .unwrap();
    let counted: i64 = sqlx::query_scalar(ON_A_TEMPORARY_TABLE)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    let _answer: i64 = sqlx::query_scalar(REMEMBERED)
        .bind(1_i64)
        .fetch_one(&mut *connection)
        .await
        .unwrap();

    let mut replacement = replacement_of(&pool, connection, retiring).await;
    let held = prepared(&mut replacement).await;
    let alive: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&mut *replacement)
        .await
        .unwrap();

    assert_eq!(counted, 0);
    assert_eq!(alive, 1);
    assert!(
        !held
            .iter()
            .any(|statement| statement == ON_A_TEMPORARY_TABLE),
        "the replacement holds {held:?}"
    );
    assert!(
        held.iter().any(|statement| statement == REMEMBERED),
        "the replacement holds {held:?}"
    );
}

/// A connection that a caller opens while no retirement awaits its replacement (a pool above its
/// warm floor under load) prepares nothing up front: the caller that waits for it pays only the
/// statements it runs, as before.
#[tokio::test]
async fn a_connection_opened_while_no_retirement_awaits_its_replacement_prepares_nothing() {
    let pool = short_lived_pool();
    let mut connection = acquire_patiently(&pool).await.unwrap();
    let retiring = backend(&mut connection).await;
    let _answer: i64 = sqlx::query_scalar(REMEMBERED)
        .bind(1_i64)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    let replacement = replacement_of(&pool, connection, retiring).await;

    let mut beside = acquire_patiently(&pool).await.unwrap();
    let held = prepared(&mut beside).await;
    drop(replacement);

    assert_eq!(
        held,
        Vec::<String>::new(),
        "a connection opened beside the replacement prepares nothing up front"
    );
}
