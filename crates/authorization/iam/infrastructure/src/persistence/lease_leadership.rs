//! PostgreSQL leadership with a sticky lease (FR-6 of #23): a session-level advisory lock that a
//! dedicated connection keeps across batches, on top of the transaction-level lock of every batch.
//!
//! The batches of a task fenced only by `pg_try_advisory_xact_lock` alternate between replicas,
//! because the lock ends with every batch. Here a replica first takes the lease with
//! `pg_try_advisory_lock(<lease key>)` on a connection of its own and keeps it until that
//! connection ends, so the replica that leads one batch leads the next as well. Each batch still
//! opens its transaction with the lock of its task, and checks in `pg_locks`, inside that same
//! transaction, that the lease is still held by the backend of the lease connection: a lease that
//! the server released (a terminated backend, a lost connection) ends the leadership at the next
//! batch, and another replica takes it at its own next batch.
//!
//! The lease counts only on a session that belongs to this process alone ([`SessionGuard`]). The
//! replica marks the session when it opens it, reads it twice around a transaction boundary when it
//! took the lease, and reads it again, on the lease connection, whenever a batch opens: any
//! difference ends the leadership before the batch wrote anything.

use std::sync::{Mutex, MutexGuard, PoisonError};

use iam_domain::{Leadership, RepositoryError, SingletonLeadership, SingletonTask};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use sqlx::{Connection as _, PgConnection};

use self::session_guard::{Session, SessionRefusal};
use super::advisory_lock_leadership::{PgLeaderBatch, unavailable};

pub use self::session_guard::SessionGuard;

mod session_guard;

/// The keep-alive of the lease connection: a replica that vanished without closing its connection
/// frees the lease once the server gave up on it, after about 10 + 3 × 5 seconds.
const OPEN_LEASE: &str = "SELECT \
    set_config('iam.lease_marker', gen_random_uuid()::text, false), \
    set_config('tcp_keepalives_idle', '10', false), \
    set_config('tcp_keepalives_interval', '5', false), \
    set_config('tcp_keepalives_count', '3', false)";

const TRY_LEASE: &str = "SELECT pg_try_advisory_lock($1)";

const FREE_LEASE: &str = "SELECT pg_advisory_unlock($1)";

/// Takes the lock of the batch and reads whether the backend of the lease connection still holds
/// the lease; a `bigint` advisory key is shown in `pg_locks` as its high half in `classid`, its low
/// half in `objid` and `objsubid` 1; `pg_locks` lists every database, so the database is named too.
const OPEN_BATCH: &str = "SELECT pg_try_advisory_xact_lock($1), EXISTS (
        SELECT 1 FROM pg_locks
        WHERE locktype = 'advisory' AND granted AND pid = $2
            AND classid = $3::bigint::oid AND objid = $4::bigint::oid AND objsubid = 1
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
    )";

/// What the server knows about the session of the statement: its backend, the marker of the
/// replica, whether the backend holds the lease, and the client that is connected to it.
const READ_SESSION: &str =
    "SELECT pid, current_setting('iam.lease_marker', true) AS marker, EXISTS (
        SELECT 1 FROM pg_locks
        WHERE locktype = 'advisory' AND granted AND pg_locks.pid = pg_backend_pid()
            AND classid = $1::bigint::oid AND objid = $2::bigint::oid AND objsubid = 1
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
    ) AS leased, host(client_addr) AS client_addr, client_port
    FROM pg_stat_activity WHERE pid = pg_backend_pid()";

/// The connection that holds, or tries to take, the lease.
#[derive(Debug)]
struct Lease {
    connection: PgConnection,
    marker: String,
    /// The session that holds the lease, once the guard accepted it.
    session: Option<Session>,
}

/// How the opening of a batch ended.
enum Opened {
    Leader(PgLeaderBatch),
    /// The lease is held, but a batch of the replica that held it before still runs.
    Busy,
    /// The server no longer holds the lease for this replica.
    LeaseLost,
}

/// Leads the batches of a task while it holds the lease `lease_key`. One loop opens its batches;
/// the lease connection is taken out while a batch opens and kept again afterwards.
#[derive(Debug)]
pub struct PgLeaseLeadership {
    pool: sqlx::PgPool,
    lease_key: i64,
    guard: SessionGuard,
    lease: Mutex<Option<Lease>>,
    refused: Mutex<Option<SessionRefusal>>,
}

impl PgLeaseLeadership {
    /// Builds the leadership over a pool; the lease connection is taken from it on the first batch
    /// and detached, so the pool opens a replacement. `lease_key` differs from the lock key of
    /// every task; `guard` judges the session that takes the lease.
    #[must_use]
    pub const fn new(pool: sqlx::PgPool, lease_key: i64, guard: SessionGuard) -> Self {
        Self {
            pool,
            lease_key,
            guard,
            lease: Mutex::new(None),
            refused: Mutex::new(None),
        }
    }

    async fn open(&self, task: &SingletonTask) -> Result<Leadership, RepositoryError> {
        if let Err(refusal) = self.guard.precondition() {
            self.refuse(refusal);
            return Ok(Leadership::Follower);
        }
        let kept = locked(&self.lease).take();
        let lease = match kept {
            Some(lease) => lease,
            None => self.connect().await?,
        };
        let mut lease = match self.hold(lease).await? {
            Ok(lease) => lease,
            Err(refusal) => {
                self.refuse(refusal);
                return Ok(Leadership::Follower);
            }
        };
        let Some(session) = lease.session.clone() else {
            self.keep(lease);
            return Ok(Leadership::Follower);
        };
        let opened = self.open_batch(task, &mut lease, &session).await;
        if matches!(opened, Ok(Opened::LeaseLost)) {
            log_lease_lost(self.lease_key);
        } else {
            self.keep(lease);
        }
        Ok(match opened? {
            Opened::Leader(batch) => Leadership::Leader(Box::new(batch)),
            Opened::Busy | Opened::LeaseLost => Leadership::Follower,
        })
    }

    /// Keeps the lease connection for the next batch.
    fn keep(&self, lease: Lease) {
        *locked(&self.lease) = Some(lease);
    }

    /// Logs why this replica does not lead, once for as long as the reason stays the same: the
    /// next batch asks again.
    fn refuse(&self, refusal: SessionRefusal) {
        let mut last = locked(&self.refused);
        if last.as_ref() != Some(&refusal) {
            log_refused(self.lease_key, &refusal);
            *last = Some(refusal);
        }
    }

    /// The lease connection, which tried to take the lease unless it already holds it; a failed
    /// connection is dropped, and the next batch opens a new one. A session that the guard refuses
    /// never takes the lease: behind a pooler, closing the connection would not free it.
    async fn hold(
        &self,
        mut lease: Lease,
    ) -> Result<Result<Lease, SessionRefusal>, RepositoryError> {
        if lease.session.is_some() {
            return Ok(Ok(lease));
        }
        let before = self.session_of(&mut lease.connection).await?;
        if let Err(refusal) = self.guard.check(&before) {
            report_release(lease.connection.close().await.map_err(unavailable));
            return Ok(Err(refusal));
        }
        let held: bool = sqlx::query_scalar(TRY_LEASE)
            .bind(self.lease_key)
            .fetch_one(&mut lease.connection)
            .await
            .map_err(unavailable)?;
        if !held {
            return Ok(Ok(lease));
        }
        match self.judge(&mut lease).await? {
            Ok(session) => {
                lease.session = Some(session);
                *locked(&self.refused) = None;
                self.guard.report_skipped();
                log_lease_taken(self.lease_key);
                Ok(Ok(lease))
            }
            Err(refusal) => {
                let freed = sqlx::query(FREE_LEASE)
                    .bind(self.lease_key)
                    .execute(&mut lease.connection)
                    .await;
                report_release(freed.map(|_done| ()).map_err(unavailable));
                report_release(lease.connection.close().await.map_err(unavailable));
                Ok(Err(refusal))
            }
        }
    }

    /// The session that took the lease, when it is one of this process: it is read inside a
    /// transaction and again after it, and both have to be the marked session with the lease.
    async fn judge(
        &self,
        lease: &mut Lease,
    ) -> Result<Result<Session, SessionRefusal>, RepositoryError> {
        let mut transaction = lease.connection.begin().await.map_err(unavailable)?;
        let inside = self.session_of(&mut transaction).await?;
        transaction.commit().await.map_err(unavailable)?;
        let after = self.session_of(&mut lease.connection).await?;
        let marked = after.marker.as_ref() == Some(&lease.marker);
        if inside != after || !marked || !after.leased {
            return Ok(Err(SessionRefusal::Changed));
        }
        Ok(self.guard.check(&after).map(|()| after))
    }

    async fn session_of(&self, connection: &mut PgConnection) -> Result<Session, RepositoryError> {
        let (high, low) = halves(self.lease_key);
        sqlx::query_as(READ_SESSION)
            .bind(high)
            .bind(low)
            .fetch_one(connection)
            .await
            .map_err(unavailable)
    }

    async fn connect(&self) -> Result<Lease, RepositoryError> {
        let mut connection = self.pool.acquire().await.map_err(unavailable)?.detach();
        let (marker, _idle, _interval, _count): (String, String, String, String) =
            sqlx::query_as(OPEN_LEASE)
                .fetch_one(&mut connection)
                .await
                .map_err(unavailable)?;
        Ok(Lease {
            connection,
            marker,
            session: None,
        })
    }

    async fn open_batch(
        &self,
        task: &SingletonTask,
        lease: &mut Lease,
        session: &Session,
    ) -> Result<Opened, RepositoryError> {
        let (high, low) = halves(self.lease_key);
        let mut transaction = self.pool.begin().await.map_err(unavailable)?;
        let (locked, leased): (bool, bool) = sqlx::query_as(OPEN_BATCH)
            .bind(task.lock_key())
            .bind(session.pid)
            .bind(high)
            .bind(low)
            .fetch_one(&mut *transaction)
            .await
            .map_err(unavailable)?;
        // A connection that broke holds no lease, whatever the server still shows for its backend.
        let same = leased
            && self
                .session_of(&mut lease.connection)
                .await
                .is_ok_and(|current| current == *session);
        if locked && same {
            return Ok(Opened::Leader(PgLeaderBatch::led(*task, transaction)));
        }
        transaction.rollback().await.map_err(unavailable)?;
        Ok(if same {
            Opened::Busy
        } else {
            Opened::LeaseLost
        })
    }

    /// Releases the lease and closes its connection; the next batch takes it again if it is free.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the connection fails; the server then frees the lease
    /// with the connection.
    pub async fn release_lease(&self) -> Result<(), RepositoryError> {
        let kept = locked(&self.lease).take();
        let Some(lease) = kept else {
            return Ok(());
        };
        lease.connection.close().await.map_err(unavailable)
    }

    /// Releases the lease; a connection that fails to close frees the lease on the server all the
    /// same, so the failure is only logged.
    async fn give_up(&self) {
        report_release(self.release_lease().await);
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Logs a release whose connection did not close cleanly; a clean release logs nothing.
fn report_release(released: Result<(), RepositoryError>) {
    if let Err(error) = released {
        log_release_failed(&error);
    }
}

fn log_release_failed(error: &RepositoryError) {
    let failure = DependencyFailure::caused_by("singleton.release", Dependency::Database, error);
    log_failure!(
        WARN,
        failure,
        "the singleton lease connection did not close cleanly"
    );
}

/// The high and the low 32 bits of `key`, as `pg_locks` shows them.
const fn halves(key: i64) -> (i64, i64) {
    const LOW_BITS: i64 = 0xFFFF_FFFF;
    ((key >> 32) & LOW_BITS, key & LOW_BITS)
}

fn log_lease_taken(lease_key: i64) {
    tracing::info!(lease_key, "this replica took the singleton lease");
}

/// Logged when the guard refuses the session of the lease.
const REFUSED_LEASE: &str =
    "this replica does not take the singleton lease: it needs a direct database session";

fn log_refused(lease_key: i64, refusal: &SessionRefusal) {
    let failure =
        DependencyFailure::caused_by("singleton.check_session", Dependency::Database, refusal)
            .or_kind(ErrorKind::Configuration);
    log_failure!(ERROR, failure, REFUSED_LEASE; lease_key);
}

fn log_lease_lost(lease_key: i64) {
    tracing::warn!(lease_key, "this replica lost the singleton lease");
}

#[async_trait::async_trait]
impl SingletonLeadership for PgLeaseLeadership {
    async fn begin(&self, task: &SingletonTask) -> Result<Leadership, RepositoryError> {
        self.open(task).await
    }

    async fn release(&self) {
        self.give_up().await;
    }
}

#[cfg(test)]
mod tests;
