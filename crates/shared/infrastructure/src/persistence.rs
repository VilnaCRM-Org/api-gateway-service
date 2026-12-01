//! PostgreSQL pool factory and the migrations embedded in the binary.

use std::str::FromStr as _;
use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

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
/// A connection that reached it is closed when it goes back to the pool or when the reaper of the
/// pool finds it idle.
pub const POOL_MAX_LIFETIME: Duration = Duration::from_mins(30);

/// Shortest lifetime [`connect_lazy`] gives a connection. The reaper of the pool runs once per
/// lifetime, so a zero lifetime would keep it running without a pause.
pub const MIN_POOL_MAX_LIFETIME: Duration = Duration::from_millis(100);

/// The warm floor of the pool: the connections that sqlx keeps open while the pool is quiet.
///
/// When a connection reaches its lifetime, sqlx opens its replacement in the background, so the
/// first query after a long idle period does not open a connection itself (#23).
pub const WARM_CONNECTIONS: u32 = 1;

/// Settings of the PostgreSQL pool.
///
/// `url` carries the password: never format a value of this type with `{:?}` and never log it.
#[derive(Debug, Clone)]
pub struct PostgresSettings {
    /// `postgres://` or `postgresql://` URL of the database.
    pub url: String,
    /// Upper bound of open connections.
    pub max_connections: u32,
    /// How long a caller waits for a free connection.
    pub acquire_timeout: Duration,
    /// `statement_timeout` set on every connection; [`connect_lazy`] keeps it between
    /// [`MIN_STATEMENT_TIMEOUT`] and [`MAX_STATEMENT_TIMEOUT`].
    pub statement_timeout: Duration,
    /// How long a connection lives; [`POOL_MAX_LIFETIME`] in production, and never below
    /// [`MIN_POOL_MAX_LIFETIME`]. A test shortens it to age the connections out on purpose.
    pub max_lifetime: Duration,
}

/// Builds the pool without opening a connection, so the service starts while the database is down.
///
/// An idle connection stays open until its lifetime (`settings.max_lifetime`) ends (story 1.5 of
/// #23): the default idle timeout of 10 minutes closed every connection of a quiet pool, so the
/// first event after a long idle period paid for new connections, their authentication and their
/// prepared statements. The pool also keeps [`WARM_CONNECTIONS`] open: without that floor the
/// reaper of sqlx closed every idle connection that reached its lifetime and opened none, so a
/// quiet pool was empty again after its lifetime. With the floor, sqlx opens the replacement in
/// the background as soon as it closes an expired connection, both in the reaper and when an
/// expired connection goes back to the pool. Nothing is opened before the first query: the pool
/// stays lazy.
///
/// # Errors
///
/// Returns the parse error when `settings.url` is not a valid PostgreSQL URL.
pub fn connect_lazy(settings: &PostgresSettings) -> Result<PgPool, sqlx::Error> {
    let timeout = statement_timeout_millis(settings.statement_timeout);
    let options =
        PgConnectOptions::from_str(&settings.url)?.options([("statement_timeout", timeout)]);
    Ok(PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .acquire_timeout(settings.acquire_timeout)
        .min_connections(WARM_CONNECTIONS)
        .max_lifetime(settings.max_lifetime.max(MIN_POOL_MAX_LIFETIME))
        .idle_timeout(None)
        .connect_lazy_with(options))
}

/// The `statement_timeout` value in whole milliseconds, never 0 and never above the maximum.
fn statement_timeout_millis(timeout: Duration) -> String {
    timeout
        .clamp(MIN_STATEMENT_TIMEOUT, MAX_STATEMENT_TIMEOUT)
        .as_millis()
        .to_string()
}

#[cfg(test)]
mod tests;
