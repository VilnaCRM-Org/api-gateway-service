//! The data of the subgraph registration operations: the request body, the responses and the list
//! parameters, shared by the REST handlers and the GraphQL resolvers (ADR 0034, FR-7).

use iam_domain::{ServiceName, SubgraphRegistrationParts, UpstreamId};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use validator::Validate;

use crate::error::IamError;
use crate::http::dto::DEFAULT_PAGE_SIZE;
use crate::query::list_subgraphs::{ListSubgraphsQuery, SubgraphPage};

/// The service of a path, an argument or a cursor named by `property`.
///
/// # Errors
///
/// [`IamError::Invalid`] with a violation of `property` unless the text is a service name.
pub(crate) fn parse_service(text: &str, property: &str) -> Result<ServiceName, IamError> {
    ServiceName::new(text)
        .map_err(|error| IamError::invalid_property(property, &error.to_string(), error.code()))
}

/// The upstream of a binding named by the text of `upstreamId`.
///
/// # Errors
///
/// [`IamError::Invalid`] with a violation of `upstreamId` unless the text is a UUID.
pub(crate) fn parse_upstream(text: &str) -> Result<UpstreamId, IamError> {
    UpstreamId::parse(text).map_err(|_error| {
        IamError::invalid_property("upstreamId", "This value is not a valid UUID.", "uuid")
    })
}

/// Body of the subgraph registration operation.
#[derive(Debug, Clone, Deserialize, ToSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(as = RegisterSubgraphRequest)]
pub struct RegisterSubgraphRequest {
    /// The URL the federation router calls for the subgraph: `http` or `https`, with a host,
    /// without user information or a fragment, at most 2,048 bytes.
    #[schema(max_length = 2048, example = "http://federation-stub:4001/graphql")]
    pub routing_url: String,
    /// The gateway upstream that serves the subgraph, so that the gateway can call it directly; it
    /// must be stored and serve the catalogue service of the subgraph. Absent or null leaves the
    /// subgraph unbound.
    #[serde(default)]
    #[schema(format = Uuid, example = "0190f2a8-7b3c-7d4e-8f10-1234567890ad")]
    pub upstream_id: Option<String>,
    /// The absolute path at which the upstream serves the subgraph: it starts with `/` and holds
    /// no query or fragment, at most 2,048 bytes; `/graphql` when absent. It needs `upstreamId`.
    #[serde(default)]
    #[schema(max_length = 2048, example = "/graphql")]
    pub path: Option<String>,
}

/// The registration of a service as a subgraph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = Subgraph)]
pub struct SubgraphResponse {
    /// The registered service.
    #[schema(example = "stub")]
    pub service: String,
    /// The URL the federation router calls for the subgraph.
    #[schema(example = "http://federation-stub:4001/graphql")]
    pub routing_url: String,
    /// The gateway upstream that serves the subgraph; null for an unbound subgraph.
    #[schema(format = Uuid, example = "0190f2a8-7b3c-7d4e-8f10-1234567890ad")]
    pub upstream_id: Option<String>,
    /// The absolute path at which the upstream serves the subgraph; null for an unbound subgraph.
    #[schema(example = "/graphql")]
    pub path: Option<String>,
    /// When the service was first registered, as an RFC 3339 UTC time.
    #[schema(format = DateTime, example = "2026-12-05T10:15:30.123456Z")]
    pub created_at: String,
    /// When the routing URL or the binding was last written, as an RFC 3339 UTC time.
    #[schema(format = DateTime, example = "2026-12-05T10:15:30.123456Z")]
    pub updated_at: String,
}

impl From<SubgraphRegistrationParts> for SubgraphResponse {
    fn from(registration: SubgraphRegistrationParts) -> Self {
        let binding = registration.binding.as_ref();
        Self {
            service: registration.service.to_string(),
            routing_url: registration.routing_url.to_string(),
            upstream_id: binding.map(|binding| binding.upstream_id.to_string()),
            path: binding.map(|binding| binding.path.to_string()),
            created_at: humantime::format_rfc3339_micros(registration.created_at).to_string(),
            updated_at: humantime::format_rfc3339_micros(registration.updated_at).to_string(),
        }
    }
}

/// One page of subgraph registrations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = SubgraphPage)]
pub struct SubgraphPageResponse {
    /// The registrations of the page, in the order of their services.
    pub items: Vec<SubgraphResponse>,
    /// The `after` value of the next page; absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl From<SubgraphPage> for SubgraphPageResponse {
    fn from(page: SubgraphPage) -> Self {
        Self {
            items: page
                .registrations
                .into_iter()
                .map(SubgraphResponse::from)
                .collect(),
            next_cursor: page.next_after.map(|service| service.to_string()),
        }
    }
}

/// The result of a subgraph removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = RemovedSubgraph)]
pub struct RemovedSubgraphResponse {
    /// The service whose registration was removed.
    #[schema(example = "stub")]
    pub service: String,
}

impl From<&ServiceName> for RemovedSubgraphResponse {
    fn from(service: &ServiceName) -> Self {
        Self {
            service: service.to_string(),
        }
    }
}

/// Query parameters of the subgraph list; `limit` is signed so that a negative value is a 422, not
/// a parse error.
#[derive(Debug, Clone, Deserialize, IntoParams, Validate)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListSubgraphsParams {
    /// The largest number of registrations of the page.
    #[param(minimum = 1, maximum = 100, default = 30)]
    #[validate(range(min = 1, max = 100, message = "This value must be between 1 and 100."))]
    pub limit: i32,
    /// The `nextCursor` of the previous page; absent for the first page.
    #[param(pattern = "^[a-z][a-z0-9]*(-[a-z0-9]+)*$")]
    pub after: Option<String>,
}

impl Default for ListSubgraphsParams {
    fn default() -> Self {
        Self {
            limit: DEFAULT_PAGE_SIZE,
            after: None,
        }
    }
}

impl ListSubgraphsParams {
    /// The query for these parameters; call it after validation, which makes `limit` positive.
    ///
    /// # Errors
    ///
    /// [`IamError::Invalid`] with a violation of `after` for a cursor that is not a service name.
    pub fn into_query(self) -> Result<ListSubgraphsQuery, IamError> {
        let after = self
            .after
            .as_deref()
            .map(|text| parse_service(text, "after"))
            .transpose()?;
        Ok(ListSubgraphsQuery {
            limit: self.limit.unsigned_abs(),
            after,
        })
    }
}

#[cfg(test)]
mod tests;
