//! The statements that the connections of a pool prepared, which a connection that retires hands
//! to the connection that replaces it (FR-9 of #23).
//!
//! sqlx prepares every statement on each connection at its first use, and a new server process
//! starts with cold catalog caches: the first transaction on a replacement parses and analyses
//! each of its statements again, and waits for one describe round trip per statement. The
//! replacement of a retired connection, which the pool opens in the background, prepares the
//! remembered statements before the pool hands it out, so that cost leaves the path.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use sqlx::postgres::types::Oid;
use sqlx::postgres::{PgConnection, PgTypeInfo};
use sqlx::{AssertSqlSafe, Executor as _, SqlSafeStr as _};

/// How many statements the memory keeps: as many as the statement cache of one sqlx connection
/// holds by default, so a replacement never evicts a statement it has just prepared.
pub(super) const REMEMBERED_STATEMENTS: usize = 100;

/// The statements that the server process behind a connection holds prepared through the
/// extended protocol (those of sqlx), oldest first, with the types of their parameters.
const PREPARED_STATEMENTS: &str = "SELECT statement, parameter_types::oid[] \
    FROM pg_prepared_statements WHERE NOT from_sql ORDER BY prepare_time";

/// A statement prepared through the extended protocol: its text and the types of its parameters,
/// which the replacement prepares it with, so the statement it caches binds the same values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Prepared {
    sql: Arc<str>,
    parameters: Vec<Oid>,
}

impl Prepared {
    pub(super) fn new(sql: impl Into<Arc<str>>, parameters: Vec<Oid>) -> Self {
        Self {
            sql: sql.into(),
            parameters,
        }
    }
}

/// The most recently prepared statements of a pool, at most `capacity`, each once.
#[derive(Debug)]
pub(super) struct StatementMemory {
    capacity: usize,
    statements: Mutex<VecDeque<Prepared>>,
}

impl StatementMemory {
    pub(super) const fn new(capacity: usize) -> Self {
        Self {
            capacity,
            statements: Mutex::new(VecDeque::new()),
        }
    }

    /// Remembers `statements` as the most recent ones, in their order; a statement with the same
    /// text is replaced, and the oldest statements beyond the capacity are forgotten.
    pub(super) fn remember(&self, statements: impl IntoIterator<Item = Prepared>) {
        let mut remembered = locked(&self.statements);
        for statement in statements {
            remembered.retain(|known| known.sql != statement.sql);
            remembered.push_back(statement);
        }
        while remembered.len() > self.capacity {
            remembered.pop_front();
        }
        drop(remembered);
    }

    /// Forgets the statement whose text is `sql`.
    pub(super) fn forget(&self, sql: &str) {
        locked(&self.statements).retain(|known| &*known.sql != sql);
    }

    /// The remembered statements, oldest first.
    pub(super) fn recalled(&self) -> Vec<Prepared> {
        locked(&self.statements).iter().cloned().collect()
    }
}

/// The statements that the server process behind `connection` holds prepared, oldest first.
///
/// # Errors
///
/// The error of the query; the caller retires the connection all the same.
pub(super) async fn prepared_on(
    connection: &mut PgConnection,
) -> Result<Vec<Prepared>, sqlx::Error> {
    let rows: Vec<(String, Vec<Oid>)> = sqlx::query_as(PREPARED_STATEMENTS)
        .persistent(false)
        .fetch_all(&mut *connection)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(sql, parameters)| Prepared::new(sql, parameters))
        .collect())
}

/// Prepares every statement of `memory` on `connection` and caches it in sqlx's statement cache. A
/// statement that the server refuses (a table it reads no longer exists, or belonged to the
/// session of the retired connection) is forgotten: the query prepares it at its first use, as it
/// would without the memory.
///
/// # Errors
///
/// Any error other than a refusal of the server: the connection itself failed, and the pool does
/// not hand it out.
pub(super) async fn prepare_remembered(
    connection: &mut PgConnection,
    memory: &StatementMemory,
) -> Result<(), sqlx::Error> {
    for statement in memory.recalled() {
        let parameters: Vec<PgTypeInfo> = statement
            .parameters
            .iter()
            .map(|oid| PgTypeInfo::with_oid(*oid))
            .collect();
        let sql = AssertSqlSafe(Arc::clone(&statement.sql)).into_sql_str();
        match (&mut *connection).prepare_with(sql, &parameters).await {
            Ok(_statement) => {}
            Err(sqlx::Error::Database(_refused)) => memory.forget(&statement.sql),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
