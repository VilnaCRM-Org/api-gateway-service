//! The wait for PostgreSQL that the commands of a Job share.

use std::error::Error;
use std::io;
use std::time::Duration;

use shared_infrastructure::persistence::{PostgresSettings, connect_lazy};
use shared_logging::{Dependency, DependencyFailure, log_failure};
use sqlx::error::DatabaseError;
use sqlx::{ConnectOptions as _, PgPool};
use tokio::runtime::Runtime;
use tokio::time::Instant;

/// Pause between two attempts to reach the database.
const ATTEMPT_INTERVAL: Duration = Duration::from_secs(1);

/// The codes of a server that will accept a connection later: `admin_shutdown`, `crash_shutdown`,
/// `cannot_connect_now` and `too_many_connections`.
const PASSING_CODES: [&str; 4] = ["57P01", "57P02", "57P03", "53300"];

/// Tries to open a connection, one attempt per second, until the wait timeout has elapsed, and
/// logs every failed attempt. The error of the last attempt is returned.
///
/// Only a database that cannot be reached yet is waited for (see [`is_passing`]): a new pod may
/// have no network for some seconds, and a database may still start. Any other error, such as a
/// wrong password or an untrusted certificate, is returned at once.
///
/// The timeout is a deadline measured from the first attempt: an attempt is limited to the time
/// left, and no attempt starts once the deadline has passed. A wait shorter than a second still
/// makes one attempt. An attempt is one connection, not a pool acquisition: a pool retries until
/// its own timeout, so the attempts would no longer be a second apart. Each attempt lasts at most
/// `Wait::limit`.
pub(super) fn wait_for_database(
    runtime: &Runtime,
    pool: &PgPool,
    wait: Wait,
) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    for number in 1..wait.attempts {
        let limit = wait.limit.min(time_left(started, wait.timeout));
        let Err(error) = attempt(runtime, pool, limit, number) else {
            return Ok(());
        };
        if !is_passing(&error) {
            return Err(error.into());
        }
        runtime.block_on(tokio::time::sleep(
            ATTEMPT_INTERVAL.min(time_left(started, wait.timeout)),
        ));
        if time_left(started, wait.timeout).is_zero() {
            return Err(error.into());
        }
    }
    let limit = wait.limit.min(time_left(started, wait.timeout));
    attempt(runtime, pool, limit, wait.attempts).map_err(Into::into)
}

fn time_left(started: Instant, timeout: Duration) -> Duration {
    timeout.saturating_sub(started.elapsed())
}

#[derive(Clone, Copy)]
pub(super) struct Wait {
    /// The most attempts that fit into `timeout`, one per second, and at least one.
    attempts: u32,
    timeout: Duration,
    limit: Duration,
}

impl Wait {
    /// A wait of `timeout` with attempts of at most `limit`.
    pub(super) fn new(timeout: Duration, limit: Duration) -> Self {
        Self {
            attempts: u32::try_from(timeout.as_secs()).unwrap_or(u32::MAX).max(1),
            timeout,
            limit,
        }
    }
}

/// Whether the attempt failed because the database cannot be reached yet: the network, or a server
/// that starts, stops or has no free connection. A missing file of the certificate authority and a
/// certificate that it did not sign are I/O errors too (`NotFound`, `InvalidData`), but waiting
/// changes neither.
fn is_passing(error: &sqlx::Error) -> bool {
    if let sqlx::Error::Io(error) = error {
        return !matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::InvalidData
        );
    }
    error
        .as_database_error()
        .and_then(DatabaseError::code)
        .is_some_and(|code| PASSING_CODES.contains(&&*code))
}

fn attempt(
    runtime: &Runtime,
    pool: &PgPool,
    limit: Duration,
    number: u32,
) -> Result<(), sqlx::Error> {
    let started = Instant::now();
    runtime
        .block_on(connect_within(pool, limit))
        .inspect_err(|error| log_waiting(error, started.elapsed(), number))
}

/// Opens one connection outside the pool, whose own error says only that its wait is over.
///
/// # Errors
///
/// Why the server did not accept the connection within the acquire timeout of `settings`.
pub(super) async fn connect_once(settings: &PostgresSettings) -> Result<(), sqlx::Error> {
    let pool = connect_lazy(settings)?;
    connect_within(&pool, settings.acquire_timeout).await
}

async fn connect_within(pool: &PgPool, limit: Duration) -> Result<(), sqlx::Error> {
    let options = pool.connect_options();
    match tokio::time::timeout(limit, options.connect()).await {
        Ok(connected) => connected.map(drop),
        Err(_elapsed) => Err(sqlx::Error::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "the connection attempt timed out",
        ))),
    }
}

fn log_waiting(error: &sqlx::Error, waited: Duration, number: u32) {
    let failure = DependencyFailure::caused_by("database.connect", Dependency::Database, error)
        .after(waited)
        .on_attempt(number);
    log_failure!(WARN, failure, "waiting for database");
}

#[cfg(test)]
mod tests;
