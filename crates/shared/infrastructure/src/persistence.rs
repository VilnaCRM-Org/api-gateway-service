//! PostgreSQL pool factory and the migrations embedded in the binary.

use std::str::FromStr as _;
use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use self::retirement::Retirement;
use self::statement_memory::{
    REMEMBERED_STATEMENTS, StatementMemory, prepare_remembered, prepared_on,
};
use crate::clock::SystemClock;

/// Every migration of the `migrations/` directory at the workspace root, embedded at compile time.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../../migrations");

/// Shortest `statement_timeout` the pool sends: PostgreSQL reads 0 as "no timeout", so anything
/// below one millisecond is raised to this value.
pub const MIN_STATEMENT_TIMEOUT: Duration = Duration::from_millis(1);

/// Longest `statement_timeout` the pool sends: 24 days. PostgreSQL stores the value as a 32-bit
/// count of milliseconds (about 24.8 days) and refuses a connection that asks for more.
pub const MAX_STATEMENT_TIMEOUT: Duration = Duration::from_hours(24 * 24);

/// How long a connection of the pool lives: 30 minutes, the default of sqlx.
///
/// A connection that reached it is closed when it goes back to the pool, one at a time (see
/// [`connect_lazy`]), or when the reaper of the pool finds it idle for a whole lifetime.
pub const POOL_MAX_LIFETIME: Duration = Duration::from_mins(30);

/// Shortest lifetime [`connect_lazy`] gives a connection. The reaper of the pool runs once per
/// lifetime, so a zero lifetime would keep it running without a pause.
pub const MIN_POOL_MAX_LIFETIME: Duration = Duration::from_millis(100);

/// The warm floor of the pool: the connections it keeps open, and reopens in the background, while
/// it is quiet; always below `max_connections` (see [`connect_lazy`]).
///
/// It covers what the revocation path of IAM holds at once after a quiet period (FR-9 of #23): the
/// apply transaction of the User service consumer, and the batch transaction of the outbox relay
/// with one query of the batch beside it (3), the polls of the singleton tasks that run beside
/// them, and the floor connection that is being renewed (one at a time). Measured with the idle
/// test of `latency.rs` (pool lifetime 1 s, eight runs each): a floor of 3, 4 and 5 still opened a
/// connection on the path in 8, 2 and 1 of the runs, a floor of 6 in none.
pub const WARM_CONNECTIONS: u32 = 6;

/// Settings of the PostgreSQL pool.
///
/// `url` carries the password: never format a value of this type with `{:?}` and never log it.
#[derive(Debug, Clone)]
pub struct PostgresSettings {
    /// `postgres://` or `postgresql://` URL of the database.
    pub url: String,
    /// Upper bound of open connections; a quiet pool keeps [`WARM_CONNECTIONS`] of them open,
    /// always fewer than this bound (see [`connect_lazy`]).
    pub max_connections: u32,
    /// How long a caller waits for a free connection.
    pub acquire_timeout: Duration,
    /// `statement_timeout` set on every connection; [`connect_lazy`] keeps it between
    /// [`MIN_STATEMENT_TIMEOUT`] and [`MAX_STATEMENT_TIMEOUT`].
    pub statement_timeout: Duration,
    /// How long a connection lives; [`POOL_MAX_LIFETIME`] in production, and never below
    /// [`MIN_POOL_MAX_LIFETIME`]. A test shortens it to age the connections out on purpose. It is
    /// also how long a connection may stay idle before the reaper closes it.
    pub max_lifetime: Duration,
}

/// Builds the pool without opening a connection, so the service starts while the database is down.
///
/// A connection lives `settings.max_lifetime` (never below [`MIN_POOL_MAX_LIFETIME`]), and the
/// pool pays for its replacement in the background, so the first event after a quiet period never
/// opens a connection itself (FR-9 of #23):
///
/// - The pool keeps [`WARM_CONNECTIONS`] open while it is quiet (always fewer than
///   `settings.max_connections`), and sqlx opens the replacement of a closed floor connection in
///   the background. With a warm floor of one connection, a quiet pool shrank to the connections of
///   the tasks that kept polling (the relay holds two), and the first revocation after the quiet
///   period (the consumer's apply transaction, the relay's batch transaction and its queries,
///   beside the other singleton tasks) opened the others itself: TCP, SCRAM authentication and the
///   start of a server process, 200 to 430 ms in a debug build on the CI runner. The floor stays
///   below the maximum: while the database is down every task that reopens the floor holds a
///   permit of the pool through its backoff, and with a floor equal to the maximum the pool
///   answered `PoolTimedOut` for up to a minute after the database came back.
/// - A connection that reached its lifetime is closed when it goes back to the pool, and only
///   while no other retirement is still being replaced (`Retirement`); the others stay in use and
///   retire at a later return. sqlx's own lifetime closed every expired connection at its return,
///   so connections opened together retired together and left the pool short of idle connections
///   until their replacements were open.
/// - A connection that retires hands the statements it prepared (`pg_prepared_statements`, the
///   latest 100 of the pool) to its replacement, which prepares them, with the same parameter
///   types, before the pool hands it out (`StatementMemory`). Without it, every connection after a
///   quiet period was a server process that had never run the path's statements, and the first
///   revocation parsed each of them against cold catalog caches and waited for a describe round
///   trip per statement: its apply transaction took 36 to 74 ms instead of 11 to 18 ms locally
///   (1 s lifetime, 4 s idle), and its relay stage reached 115 ms on the CI runner. A statement
///   the replacement cannot prepare is left out; a connection that a caller opens while no
///   retirement awaits its replacement prepares nothing, so a burst above the floor pays only its
///   own statements.
/// - A connection that stayed idle for a whole lifetime is closed by the reaper of sqlx, which
///   does not replace a connection above the warm floor and reopens the floor one connection at a
///   time: it opens the replacement of a floor connection before it closes the next one. The
///   replacements of a pass must be open before the next pass, one lifetime later; a pass that runs
///   past it closes the remaining expired connections without replacing them until the next pass,
///   which a lifetime of minutes leaves no room for. A connection is never closed for its age on
///   the way to a query. The default idle timeout of 10 minutes is not used (story 1.5 of #23): it
///   emptied a quiet pool.
///
/// Nothing is opened before the first query: the pool stays lazy.
///
/// # Errors
///
/// Returns the parse error when `settings.url` is not a valid PostgreSQL URL.
pub fn connect_lazy(settings: &PostgresSettings) -> Result<PgPool, sqlx::Error> {
    let timeout = statement_timeout_millis(settings.statement_timeout);
    let options =
        PgConnectOptions::from_str(&settings.url)?.options([("statement_timeout", timeout)]);
    let lifetime = pool_lifetime(settings.max_lifetime);
    let retirement = Arc::new(Retirement::new(
        SystemClock,
        lifetime,
        replacement_pause(settings.acquire_timeout, lifetime),
    ));
    let on_connect = Arc::clone(&retirement);
    let memory = Arc::new(StatementMemory::new(REMEMBERED_STATEMENTS));
    let to_prepare = Arc::clone(&memory);
    Ok(PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .acquire_timeout(settings.acquire_timeout)
        .min_connections(warm_floor(settings.max_connections))
        .max_lifetime(None)
        .idle_timeout(lifetime)
        .after_connect(move |connection, _metadata| {
            let retirement = Arc::clone(&on_connect);
            let memory = Arc::clone(&to_prepare);
            Box::pin(async move {
                if retirement.awaits_replacement() {
                    prepare_remembered(connection, &memory).await?;
                }
                retirement.connected();
                Ok(())
            })
        })
        .after_release(move |connection, metadata| {
            let retires = retirement.retires(metadata.age);
            let memory = Arc::clone(&memory);
            Box::pin(async move {
                if retires {
                    hand_over(connection, &memory).await;
                }
                Ok(!retires)
            })
        })
        .connect_lazy_with(options))
}

/// Remembers the statements of a connection that retires, for its replacement. A connection whose
/// statements cannot be read retires all the same and hands nothing over: its replacement prepares
/// those statements at their first use.
async fn hand_over(connection: &mut sqlx::PgConnection, memory: &StatementMemory) {
    if let Ok(statements) = prepared_on(connection).await {
        memory.remember(statements);
    }
}

/// The connections the pool keeps open: [`WARM_CONNECTIONS`], and always at least one connection
/// fewer than `max_connections`.
///
/// While the database is down, every task that reopens the floor holds a permit of the pool through
/// its backoff (up to 60 s in sqlx); the permits above the floor stay free, so a caller opens its
/// own connection as soon as the database is back instead of timing out behind those tasks.
fn warm_floor(max_connections: u32) -> u32 {
    WARM_CONNECTIONS.min(max_connections.saturating_sub(1))
}

/// The lifetime of a connection: `max_lifetime`, never below [`MIN_POOL_MAX_LIFETIME`].
fn pool_lifetime(max_lifetime: Duration) -> Duration {
    max_lifetime.max(MIN_POOL_MAX_LIFETIME)
}

/// How long the retirement of a connection waits for its replacement before the next connection
/// may retire without one: the time a caller waits for a connection, which bounds the opening of a
/// connection, and never more than half a lifetime.
fn replacement_pause(acquire_timeout: Duration, lifetime: Duration) -> Duration {
    acquire_timeout.min(lifetime.checked_div(2).unwrap_or(lifetime))
}

/// The `statement_timeout` value in whole milliseconds, never 0 and never above the maximum.
fn statement_timeout_millis(timeout: Duration) -> String {
    timeout
        .clamp(MIN_STATEMENT_TIMEOUT, MAX_STATEMENT_TIMEOUT)
        .as_millis()
        .to_string()
}

mod retirement;
mod statement_memory;

#[cfg(test)]
mod tests;
