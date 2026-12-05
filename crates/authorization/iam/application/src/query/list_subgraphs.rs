//! Lists the subgraph registrations with cursor pagination (ADR 0034, FR-7).

use std::sync::Arc;

use iam_domain::{ServiceName, SubgraphRegistrationParts, SubgraphRegistrationRepository};
use shared_domain::{Query, QueryHandler};

use crate::error::IamError;

/// The largest page of subgraph registrations.
pub const MAX_PAGE_SIZE: u32 = 100;

/// Asks for one page of the subgraph registrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListSubgraphsQuery {
    /// The largest number of registrations of the page; a value outside 1 to [`MAX_PAGE_SIZE`] is
    /// brought into that range.
    pub limit: u32,
    /// The last service of the previous page; none for the first page.
    pub after: Option<ServiceName>,
}

/// One page of subgraph registrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphPage {
    /// The registrations of the page, in the order of their services.
    pub registrations: Vec<SubgraphRegistrationParts>,
    /// The cursor of the next page: the last service of this one; none when none follows.
    pub next_after: Option<ServiceName>,
}

impl Query for ListSubgraphsQuery {
    type Output = SubgraphPage;
    type Error = IamError;
    const NAME: &'static str = "ListSubgraphsQuery";
}

/// Handles [`ListSubgraphsQuery`].
///
/// The registrations are few, one per service, so it reads them all in the order of their services
/// and keeps those after the cursor.
#[derive(Debug)]
pub struct ListSubgraphsQueryHandler {
    registrations: Arc<dyn SubgraphRegistrationRepository>,
}

impl ListSubgraphsQueryHandler {
    /// A handler over the subgraph registration repository.
    #[must_use]
    pub const fn new(registrations: Arc<dyn SubgraphRegistrationRepository>) -> Self {
        Self { registrations }
    }

    async fn list(&self, query: ListSubgraphsQuery) -> Result<SubgraphPage, IamError> {
        let size = usize::try_from(query.limit.clamp(1, MAX_PAGE_SIZE)).unwrap_or(usize::MAX);
        let mut registrations: Vec<SubgraphRegistrationParts> = self
            .registrations
            .find_all()
            .await?
            .iter()
            .map(|registration| registration.parts().clone())
            .filter(|parts| {
                query
                    .after
                    .as_ref()
                    .is_none_or(|after| &parts.service > after)
            })
            .take(size.saturating_add(1))
            .collect();
        let next_after = registrations
            .get(size.saturating_sub(1))
            .filter(|_last| registrations.len() > size)
            .map(|last| last.service.clone());
        registrations.truncate(size);
        Ok(SubgraphPage {
            registrations,
            next_after,
        })
    }
}

#[async_trait::async_trait]
impl QueryHandler<ListSubgraphsQuery> for ListSubgraphsQueryHandler {
    async fn handle(&self, query: ListSubgraphsQuery) -> Result<SubgraphPage, IamError> {
        self.list(query).await
    }
}

#[cfg(test)]
mod tests;
