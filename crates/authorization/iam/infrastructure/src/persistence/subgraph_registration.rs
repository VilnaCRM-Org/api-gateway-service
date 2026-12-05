//! PostgreSQL implementation of the subgraph registration repository port: reads `iam_subgraphs`,
//! and runs the upsert and delete statements that the unit of work contributes to a change.

use std::time::SystemTime;

use iam_domain::{
    InvalidIamValue, InvalidRoutingUrl, RepositoryError, RoutingUrl, ServiceName,
    SubgraphRegistration, SubgraphRegistrationParts, SubgraphRegistrationRepository,
};
use sqlx::PgConnection;
use sqlx::types::time::OffsetDateTime;

use crate::persistence::role::translate;

/// Reads the stored subgraph registrations.
#[derive(Debug)]
pub struct PgSubgraphRegistrationRepository {
    pool: sqlx::PgPool,
}

/// A stored value that cannot be turned back into a domain value.
#[derive(Debug, thiserror::Error)]
enum UnusableRegistrationRow {
    /// The stored service name breaks its invariant.
    #[error("a stored subgraph service is invalid")]
    Service(#[source] InvalidIamValue),
    /// The stored routing URL breaks its invariant.
    #[error("a stored routing URL is invalid")]
    RoutingUrl(#[source] InvalidRoutingUrl),
}

/// The stored registration row; it never leaves this module.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RegistrationRow {
    service: String,
    routing_url: String,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl PgSubgraphRegistrationRepository {
    /// Builds the repository over a pool; no connection is opened here.
    #[must_use]
    pub const fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    async fn select(
        &self,
        service: &ServiceName,
    ) -> Result<Option<SubgraphRegistration>, RepositoryError> {
        let row = sqlx::query_as!(
            RegistrationRow,
            "SELECT service, routing_url, created_at, updated_at
            FROM iam_subgraphs WHERE service = $1",
            service.as_str(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(translate)?;
        row.as_ref().map(restore).transpose()
    }

    async fn select_all(&self) -> Result<Vec<SubgraphRegistration>, RepositoryError> {
        let rows = sqlx::query_as!(
            RegistrationRow,
            "SELECT service, routing_url, created_at, updated_at
            FROM iam_subgraphs ORDER BY service",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(translate)?;
        rows.iter().map(restore).collect()
    }
}

/// Writes the registration inside the caller's transaction: a new row, or the routing URL and the
/// update time of the stored row of the same service. A failure leaves the rollback to the caller.
///
/// # Errors
///
/// [`RepositoryError::Unavailable`] when the storage fails.
pub async fn save_within(
    connection: &mut PgConnection,
    registration: &SubgraphRegistration,
) -> Result<(), RepositoryError> {
    let parts = registration.parts();
    sqlx::query!(
        "INSERT INTO iam_subgraphs (service, routing_url, created_at, updated_at)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (service) DO UPDATE
            SET routing_url = EXCLUDED.routing_url, updated_at = EXCLUDED.updated_at",
        parts.service.as_str(),
        parts.routing_url.as_str(),
        OffsetDateTime::from(parts.created_at),
        OffsetDateTime::from(parts.updated_at),
    )
    .execute(&mut *connection)
    .await
    .map(|_done| ())
    .map_err(translate)
}

/// Deletes the registration of the service inside the caller's transaction. A failure leaves the
/// rollback to the caller.
///
/// # Errors
///
/// [`RepositoryError::NotFound`] when the service has no registration,
/// [`RepositoryError::Unavailable`] when the storage fails.
pub async fn remove_within(
    connection: &mut PgConnection,
    service: &ServiceName,
) -> Result<(), RepositoryError> {
    let removed = sqlx::query!(
        "DELETE FROM iam_subgraphs WHERE service = $1",
        service.as_str(),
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

/// Rebuilds one stored registration; a value that breaks an invariant is unusable data.
fn restore(row: &RegistrationRow) -> Result<SubgraphRegistration, RepositoryError> {
    Ok(SubgraphRegistration::restore(SubgraphRegistrationParts {
        service: ServiceName::new(&row.service)
            .map_err(|error| unusable(UnusableRegistrationRow::Service(error)))?,
        routing_url: RoutingUrl::new(&row.routing_url)
            .map_err(|error| unusable(UnusableRegistrationRow::RoutingUrl(error)))?,
        created_at: SystemTime::from(row.created_at),
        updated_at: SystemTime::from(row.updated_at),
    }))
}

/// A stored value that cannot be rebuilt is unusable data.
fn unusable(error: UnusableRegistrationRow) -> RepositoryError {
    RepositoryError::Unavailable(Box::new(error))
}

#[async_trait::async_trait]
impl SubgraphRegistrationRepository for PgSubgraphRegistrationRepository {
    async fn find(
        &self,
        service: &ServiceName,
    ) -> Result<Option<SubgraphRegistration>, RepositoryError> {
        self.select(service).await
    }

    async fn find_all(&self) -> Result<Vec<SubgraphRegistration>, RepositoryError> {
        self.select_all().await
    }
}

#[cfg(test)]
mod tests;
