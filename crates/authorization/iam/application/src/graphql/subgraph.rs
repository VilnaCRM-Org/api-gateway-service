//! GraphQL objects, inputs and resolvers of the subgraph registrations (ADR 0034, FR-7, FR-8).
//!
//! The resolvers share the use-case calls and the DTOs of the REST handlers, so both transports
//! apply one set of rules (ADR 0021).

use async_graphql::{Context, ID, InputObject, SimpleObject};
use shared_application::http::Problem;
use validator::Validate as _;

use super::{require_caller, state};
use crate::http::dto::DEFAULT_PAGE_SIZE;
use crate::http::subgraph::dto::{
    ListSubgraphsParams, RegisterSubgraphRequest, RemovedSubgraphResponse, SubgraphPageResponse,
    SubgraphResponse,
};
use crate::http::subgraph::{list_subgraphs, register_subgraph, remove_subgraph};

/// Input of the subgraph registration mutation.
#[derive(Debug, InputObject)]
#[graphql(name = "RegisterSubgraphInput")]
pub struct RegisterSubgraphInput {
    /// The registered service: a lower-case service name such as `billing`.
    pub service: String,
    /// The URL the federation router calls for the subgraph: `http` or `https`, with a host, without user information or a fragment, at most 2,048 bytes.
    pub routing_url: String,
    /// The gateway upstream that serves the subgraph, so that the gateway can call it directly; it must be stored and serve the catalogue service of the subgraph. Null leaves the subgraph unbound.
    pub upstream_id: Option<ID>,
    /// The absolute path at which the upstream serves the subgraph: it starts with `/` and holds no query or fragment, at most 2,048 bytes; `/graphql` when null. It needs `upstreamId`.
    pub path: Option<String>,
}

/// Input of the subgraph removal mutation.
#[derive(Debug, InputObject)]
#[graphql(name = "RemoveSubgraphInput")]
pub struct RemoveSubgraphInput {
    /// The service whose registration is removed.
    pub service: String,
}

/// The registration of a service as a subgraph.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "Subgraph")]
pub struct SubgraphObject {
    /// The registered service.
    pub service: String,
    /// The URL the federation router calls for the subgraph.
    pub routing_url: String,
    /// The gateway upstream that serves the subgraph; null for an unbound subgraph.
    pub upstream_id: Option<ID>,
    /// The absolute path at which the upstream serves the subgraph; null for an unbound subgraph.
    pub path: Option<String>,
    /// When the service was first registered, as an RFC 3339 UTC time.
    pub created_at: String,
    /// When the routing URL or the binding was last written, as an RFC 3339 UTC time.
    pub updated_at: String,
}

impl From<SubgraphResponse> for SubgraphObject {
    fn from(response: SubgraphResponse) -> Self {
        Self {
            service: response.service,
            routing_url: response.routing_url,
            upstream_id: response.upstream_id.map(ID::from),
            path: response.path,
            created_at: response.created_at,
            updated_at: response.updated_at,
        }
    }
}

/// One page of subgraph registrations.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "SubgraphPage")]
pub struct SubgraphPageObject {
    /// The registrations of the page, in the order of their services.
    pub items: Vec<SubgraphObject>,
    /// The `after` value of the next page; null on the last page.
    pub next_cursor: Option<String>,
}

impl From<SubgraphPageResponse> for SubgraphPageObject {
    fn from(page: SubgraphPageResponse) -> Self {
        Self {
            items: page.items.into_iter().map(SubgraphObject::from).collect(),
            next_cursor: page.next_cursor,
        }
    }
}

/// The result of a subgraph removal.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "RemovedSubgraph")]
pub struct RemovedSubgraphObject {
    /// The service whose registration was removed.
    pub service: String,
}

impl From<RemovedSubgraphResponse> for RemovedSubgraphObject {
    fn from(response: RemovedSubgraphResponse) -> Self {
        Self {
            service: response.service,
        }
    }
}

/// Registers a subgraph as the caller of the request.
pub(super) async fn register_subgraph_field(
    ctx: &Context<'_>,
    input: RegisterSubgraphInput,
) -> Result<SubgraphObject, Problem> {
    let caller = require_caller(ctx)?;
    let request = RegisterSubgraphRequest {
        routing_url: input.routing_url,
        upstream_id: input.upstream_id.map(|id| id.as_str().to_owned()),
        path: input.path,
    };
    let registration = register_subgraph(state(ctx)?, caller, &input.service, request).await?;
    Ok(SubgraphObject::from(SubgraphResponse::from(registration)))
}

/// Removes a subgraph registration as the caller of the request.
pub(super) async fn remove_subgraph_field(
    ctx: &Context<'_>,
    input: RemoveSubgraphInput,
) -> Result<RemovedSubgraphObject, Problem> {
    let caller = require_caller(ctx)?;
    let removed = remove_subgraph(state(ctx)?, caller, &input.service).await?;
    Ok(RemovedSubgraphObject::from(RemovedSubgraphResponse::from(
        &removed,
    )))
}

/// Reads one page of subgraph registrations.
pub(super) async fn subgraphs_field(
    ctx: &Context<'_>,
    first: Option<i32>,
    after: Option<String>,
) -> Result<SubgraphPageObject, Problem> {
    require_caller(ctx)?;
    let params = ListSubgraphsParams {
        limit: first.unwrap_or(DEFAULT_PAGE_SIZE),
        after,
    };
    params.validate()?;
    let page = list_subgraphs(state(ctx)?, params).await?;
    Ok(SubgraphPageObject::from(SubgraphPageResponse::from(page)))
}

#[cfg(test)]
mod tests;
