//! PostgreSQL implementation of the supergraph repository port: reads the active row of
//! `iam_supergraphs`, and runs the activation statement that the unit of work contributes to a
//! change.
//!
//! A partial unique index keeps at most one row active. The activation deactivates the previous
//! active row and writes the new one in the caller's transaction, so a change that rolls back
//! leaves the previous active row as it was.

use std::time::SystemTime;

use iam_domain::{
    ActiveSupergraph, ContentHash, InvalidIamValue, PolicyVersion, RepositoryError,
    SupergraphActivation, SupergraphRepository,
};
use sqlx::PgConnection;
use sqlx::types::time::OffsetDateTime;

use crate::persistence::role::translate;

/// Reads the stored supergraphs.
#[derive(Debug)]
pub struct PgSupergraphRepository {
    pool: sqlx::PgPool,
}

/// A stored value that cannot be turned back into a domain value.
#[derive(Debug, thiserror::Error)]
enum UnusableSupergraphRow {
    /// The stored hash is not 32 bytes long.
    #[error("a stored supergraph hash is invalid")]
    ContentHash,
    /// The stored policy version breaks its invariant.
    #[error("a stored supergraph policy version is invalid")]
    PolicyVersion(#[source] InvalidIamValue),
}

/// The stored supergraph row; it never leaves this module.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SupergraphRow {
    content_hash: Vec<u8>,
    sdl: String,
    policy_version: i64,
    created_at: OffsetDateTime,
}

impl PgSupergraphRepository {
    /// Builds the repository over a pool; no connection is opened here.
    #[must_use]
    pub const fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    async fn select_active(&self) -> Result<Option<ActiveSupergraph>, RepositoryError> {
        let row = sqlx::query_as!(
            SupergraphRow,
            "SELECT content_hash, sdl, policy_version, created_at
            FROM iam_supergraphs WHERE active",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(translate)?;
        row.as_ref().map(restore).transpose()
    }
}

/// Makes the supergraph of `activation` the only active one inside the caller's transaction.
///
/// The previous active row is deactivated, then the supergraph is inserted under `version`, the
/// policy version of the change, or a stored row with the same hash is activated again under it.
/// A failure leaves the rollback to the caller.
///
/// # Errors
///
/// [`RepositoryError::Unavailable`] when the storage fails or the hash is not the sha256 of the
/// SDL.
pub async fn activate_within(
    connection: &mut PgConnection,
    activation: &SupergraphActivation,
    version: PolicyVersion,
) -> Result<(), RepositoryError> {
    let content_hash = activation.content_hash.as_bytes().as_slice();
    sqlx::query!(
        "UPDATE iam_supergraphs SET active = false WHERE active AND content_hash <> $1",
        content_hash,
    )
    .execute(&mut *connection)
    .await
    .map_err(translate)?;
    sqlx::query!(
        "INSERT INTO iam_supergraphs (content_hash, sdl, policy_version, created_at, active)
        VALUES ($1, $2, $3, $4, true)
        ON CONFLICT (content_hash) DO UPDATE
            SET active = true, policy_version = EXCLUDED.policy_version",
        content_hash,
        activation.sdl,
        version.value(),
        OffsetDateTime::from(activation.created_at),
    )
    .execute(&mut *connection)
    .await
    .map(|_done| ())
    .map_err(translate)
}

/// Rebuilds the stored active supergraph; a value that breaks an invariant is unusable data.
fn restore(row: &SupergraphRow) -> Result<ActiveSupergraph, RepositoryError> {
    Ok(ActiveSupergraph {
        content_hash: ContentHash::new(&row.content_hash)
            .ok_or_else(|| unusable(UnusableSupergraphRow::ContentHash))?,
        sdl: row.sdl.clone(),
        policy_version: PolicyVersion::new(row.policy_version)
            .map_err(|error| unusable(UnusableSupergraphRow::PolicyVersion(error)))?,
        created_at: SystemTime::from(row.created_at),
    })
}

/// A stored value that cannot be rebuilt is unusable data.
fn unusable(error: UnusableSupergraphRow) -> RepositoryError {
    RepositoryError::Unavailable(Box::new(error))
}

#[async_trait::async_trait]
impl SupergraphRepository for PgSupergraphRepository {
    async fn find_active(&self) -> Result<Option<ActiveSupergraph>, RepositoryError> {
        self.select_active().await
    }
}

#[cfg(test)]
mod tests;
