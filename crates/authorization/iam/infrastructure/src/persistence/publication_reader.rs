//! PostgreSQL implementation of the publication reader port: the newest published `__head` row of
//! the outbox and the oldest row that is not published (FR-82).
//!
//! The statements are checked at run time, so the offline metadata does not hold them.

use std::time::SystemTime;

use iam_domain::{PolicyVersion, Publication, PublicationReader, PublishedHead, RepositoryError};
use sqlx::Row as _;
use sqlx::types::time::OffsetDateTime;

use crate::persistence::revocation::system_time;

/// The newest `__head` state row that Kafka acknowledged.
const NEWEST_PUBLISHED_HEAD: &str = "SELECT policy_version, published_offset FROM iam_outbox
    WHERE kind = 'state' AND record_key = '__head' AND published_at IS NOT NULL
        AND published_offset IS NOT NULL
    ORDER BY policy_version DESC, seq DESC NULLS LAST
    LIMIT 1";

/// When the oldest row that Kafka did not acknowledge was written.
const OLDEST_UNPUBLISHED: &str =
    "SELECT MIN(occurred_at) AS oldest FROM iam_outbox WHERE published_at IS NULL";

/// Reads how far the outbox got.
#[derive(Debug)]
pub struct PgPublicationReader {
    pool: sqlx::PgPool,
}

impl PgPublicationReader {
    /// Builds the reader over a pool; no connection is opened here.
    #[must_use]
    pub const fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    async fn head(&self) -> Result<Option<PublishedHead>, RepositoryError> {
        let row = sqlx::query(NEWEST_PUBLISHED_HEAD)
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?;
        row.map(|row| {
            let version: i64 = row.try_get("policy_version").map_err(unavailable)?;
            let offset: i64 = row.try_get("published_offset").map_err(unavailable)?;
            Ok::<_, RepositoryError>(PublishedHead {
                version: PolicyVersion::new(version).map_err(unavailable)?,
                offset,
            })
        })
        .transpose()
    }

    async fn oldest_unpublished(&self) -> Result<Option<SystemTime>, RepositoryError> {
        let row = sqlx::query(OLDEST_UNPUBLISHED)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        let oldest: Option<OffsetDateTime> = row.try_get("oldest").map_err(unavailable)?;
        Ok(oldest.map(system_time))
    }

    async fn read(&self) -> Result<Publication, RepositoryError> {
        Ok(Publication {
            head: self.head().await?,
            oldest_unpublished_at: self.oldest_unpublished().await?,
        })
    }
}

/// Any failure of the storage or any unusable row is an unavailable repository.
fn unavailable(error: impl Into<shared_domain::BoxError>) -> RepositoryError {
    RepositoryError::Unavailable(error.into())
}

#[async_trait::async_trait]
impl PublicationReader for PgPublicationReader {
    async fn publication(&self) -> Result<Publication, RepositoryError> {
        self.read().await
    }
}

#[cfg(test)]
mod tests;
