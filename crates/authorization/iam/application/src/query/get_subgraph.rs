//! Reads the subgraph registration of one service (ADR 0034, FR-7).

use std::sync::Arc;

use iam_domain::{ServiceName, SubgraphRegistrationParts, SubgraphRegistrationRepository};
use shared_domain::{Query, QueryHandler};

use crate::error::IamError;

/// Asks for the subgraph registration of the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GetSubgraphQuery {
    /// The registered service.
    pub service: ServiceName,
}

impl Query for GetSubgraphQuery {
    type Output = Option<SubgraphRegistrationParts>;
    type Error = IamError;
    const NAME: &'static str = "GetSubgraphQuery";
}

/// Handles [`GetSubgraphQuery`]: the stored registration, or none for a service without one.
#[derive(Debug)]
pub struct GetSubgraphQueryHandler {
    registrations: Arc<dyn SubgraphRegistrationRepository>,
}

impl GetSubgraphQueryHandler {
    /// A handler over the subgraph registration repository.
    #[must_use]
    pub const fn new(registrations: Arc<dyn SubgraphRegistrationRepository>) -> Self {
        Self { registrations }
    }

    async fn get(
        &self,
        query: GetSubgraphQuery,
    ) -> Result<Option<SubgraphRegistrationParts>, IamError> {
        let registration = self.registrations.find(&query.service).await?;
        Ok(registration.map(|registration| registration.parts().clone()))
    }
}

#[async_trait::async_trait]
impl QueryHandler<GetSubgraphQuery> for GetSubgraphQueryHandler {
    async fn handle(
        &self,
        query: GetSubgraphQuery,
    ) -> Result<Option<SubgraphRegistrationParts>, IamError> {
        self.get(query).await
    }
}

#[cfg(test)]
mod tests;
