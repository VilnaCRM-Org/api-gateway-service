//! PostgreSQL implementation of the trusted document repository port: reads
//! `iam_trusted_documents`, and runs the insert and delete statements that the unit of work
//! contributes to a change.
//!
//! The table checks that the hash is the sha256 of the document, so a hash always names exactly one
//! document and a second save of the same hash changes nothing.

use std::time::SystemTime;

use iam_domain::{
    ActorRef, ClientName, DocumentHash, InvalidIamValue, InvalidTrustedDocument, RepositoryError,
    TrustedDocument, TrustedDocumentPageQuery, TrustedDocumentParts, TrustedDocumentRepository,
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
        let mut connection = self.pool.acquire().await.map_err(translate)?;
        select_within(&mut connection, hash).await
    }

    async fn select_page(
        &self,
        query: &TrustedDocumentPageQuery,
    ) -> Result<Vec<TrustedDocument>, RepositoryError> {
        let rows = sqlx::query_as!(
            TrustedDocumentRow,
            "SELECT hash, client_name, document, created_by, created_at
            FROM iam_trusted_documents
            WHERE $1::text IS NULL OR hash > $1
            ORDER BY hash
            LIMIT $2",
            query.after.as_ref().map(DocumentHash::as_str),
            i64::from(query.limit),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(translate)?;
        rows.iter().map(restore).collect()
    }

    async fn select_count(&self) -> Result<u64, RepositoryError> {
        let count =
            sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM iam_trusted_documents"#)
                .fetch_one(&self.pool)
                .await
                .map_err(translate)?;
        // `count(*)` is never negative, so its magnitude is the count itself.
        Ok(count.unsigned_abs())
    }
}

/// Reads the trusted document with the hash inside the caller's transaction, or `None` when no
/// stored document has it.
///
/// # Errors
///
/// [`RepositoryError::Unavailable`] when the storage fails or the stored row breaks an invariant.
pub async fn select_within(
    connection: &mut PgConnection,
    hash: &DocumentHash,
) -> Result<Option<TrustedDocument>, RepositoryError> {
    let row = sqlx::query_as!(
        TrustedDocumentRow,
        "SELECT hash, client_name, document, created_by, created_at
            FROM iam_trusted_documents WHERE hash = $1",
        hash.as_str(),
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(translate)?;
    row.as_ref().map(restore).transpose()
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

/// Deletes the trusted document with the hash inside the caller's transaction. A failure leaves
/// the rollback to the caller.
///
/// # Errors
///
/// [`RepositoryError::NotFound`] when no stored document has the hash, so that the change writes
/// nothing; [`RepositoryError::Unavailable`] when the storage fails.
pub async fn remove_within(
    connection: &mut PgConnection,
    hash: &DocumentHash,
) -> Result<(), RepositoryError> {
    let removed = sqlx::query!(
        "DELETE FROM iam_trusted_documents WHERE hash = $1",
        hash.as_str(),
    )
    .execute(&mut *connection)
    .await
    .map_err(translate)?;
    if removed.rows_affected() == 0 {
        Err(RepositoryError::NotFound)
    } else {
        Ok(())
    }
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

    async fn find_page(
        &self,
        query: &TrustedDocumentPageQuery,
    ) -> Result<Vec<TrustedDocument>, RepositoryError> {
        self.select_page(query).await
    }

    async fn count(&self) -> Result<u64, RepositoryError> {
        self.select_count().await
    }
}

#[cfg(test)]
mod tests;
