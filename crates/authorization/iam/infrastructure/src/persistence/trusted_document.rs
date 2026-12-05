//! PostgreSQL implementation of the trusted document repository port: reads
//! `iam_trusted_documents`, and runs the insert statement that the unit of work contributes to a
//! change.
//!
//! The table checks that the hash is the sha256 of the document, so a hash always names exactly one
//! document and a second save of the same hash changes nothing.

use std::time::SystemTime;

use iam_domain::{
    ActorRef, ClientName, DocumentHash, InvalidIamValue, InvalidTrustedDocument, RepositoryError,
    TrustedDocument, TrustedDocumentParts, TrustedDocumentRepository,
};
use sqlx::PgConnection;
use sqlx::types::time::OffsetDateTime;

use crate::persistence::role::translate;

/// Reads the stored trusted documents.
#[derive(Debug)]
pub struct PgTrustedDocumentRepository {
    pool: sqlx::PgPool,
}

/// A stored value that cannot be turned back into a domain value.
#[derive(Debug, thiserror::Error)]
enum UnusableTrustedDocumentRow {
    /// The stored hash or client name breaks its invariant.
    #[error("a stored trusted document is invalid")]
    Document(#[source] InvalidTrustedDocument),
    /// The stored creator is not an actor.
    #[error("a stored trusted document creator is invalid")]
    CreatedBy(#[source] InvalidIamValue),
}

/// The stored trusted document row; it never leaves this module.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrustedDocumentRow {
    hash: String,
    client_name: String,
    document: String,
    created_by: String,
    created_at: OffsetDateTime,
}

impl PgTrustedDocumentRepository {
    /// Builds the repository over a pool; no connection is opened here.
    #[must_use]
    pub const fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    async fn select(
        &self,
        hash: &DocumentHash,
    ) -> Result<Option<TrustedDocument>, RepositoryError> {
        let row = sqlx::query_as!(
            TrustedDocumentRow,
            "SELECT hash, client_name, document, created_by, created_at
            FROM iam_trusted_documents WHERE hash = $1",
            hash.as_str(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(translate)?;
        row.as_ref().map(restore).transpose()
    }
}

/// Inserts the trusted document inside the caller's transaction; a stored row with the same hash
/// stays as it is. A failure leaves the rollback to the caller.
///
/// # Errors
///
/// [`RepositoryError::Unavailable`] when the storage fails or the hash is not the sha256 of the
/// document.
pub async fn save_within(
    connection: &mut PgConnection,
    document: &TrustedDocument,
) -> Result<(), RepositoryError> {
    let parts = document.parts();
    sqlx::query!(
        "INSERT INTO iam_trusted_documents (hash, client_name, document, created_by, created_at)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (hash) DO NOTHING",
        parts.hash.as_str(),
        parts.client_name.as_str(),
        parts.document,
        parts.created_by.to_string(),
        OffsetDateTime::from(parts.created_at),
    )
    .execute(&mut *connection)
    .await
    .map(|_done| ())
    .map_err(translate)
}

/// Rebuilds one stored trusted document; a value that breaks an invariant is unusable data.
fn restore(row: &TrustedDocumentRow) -> Result<TrustedDocument, RepositoryError> {
    Ok(TrustedDocument::restore(TrustedDocumentParts {
        hash: DocumentHash::new(&row.hash).map_err(invalid)?,
        client_name: ClientName::new(&row.client_name).map_err(invalid)?,
        document: row.document.clone(),
        created_by: ActorRef::parse(&row.created_by)
            .map_err(|error| unusable(UnusableTrustedDocumentRow::CreatedBy(error)))?,
        created_at: SystemTime::from(row.created_at),
    }))
}

/// A stored hash or client name that breaks its invariant is unusable data.
fn invalid(error: InvalidTrustedDocument) -> RepositoryError {
    unusable(UnusableTrustedDocumentRow::Document(error))
}

/// A stored value that cannot be rebuilt is unusable data.
fn unusable(error: UnusableTrustedDocumentRow) -> RepositoryError {
    RepositoryError::Unavailable(Box::new(error))
}

#[async_trait::async_trait]
impl TrustedDocumentRepository for PgTrustedDocumentRepository {
    async fn find(&self, hash: &DocumentHash) -> Result<Option<TrustedDocument>, RepositoryError> {
        self.select(hash).await
    }
}

#[cfg(test)]
mod tests;
