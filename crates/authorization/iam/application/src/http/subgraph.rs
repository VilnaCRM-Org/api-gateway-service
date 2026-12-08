//! REST handlers of the subgraph registrations, and the use-case calls that the GraphQL resolvers
//! share (ADR 0034, FR-7, FR-8).
//!
//! A handler takes the IAM state and the problem-aware extractors only (`ApiPath`,
//! `ValidatedQuery`, `ValidatedJson` and the IAM extractor `CallerPrincipal`); the test of the
//! `handler` module checks every handler against that rule.

pub mod dto;

use axum::Json;
use axum::extract::State;
use iam_domain::{ChangeId, ServiceName, SubgraphRegistrationParts};
use shared_application::http::{ApiPath, Problem, ValidatedJson, ValidatedQuery};

use self::dto::{
    ListSubgraphsParams, RegisterSubgraphRequest, RemovedSubgraphResponse, SubgraphPageResponse,
    SubgraphResponse, parse_service, parse_upstream,
};
use super::IamState;
use super::extract::CallerPrincipal;
use crate::command::register_subgraph::RegisterSubgraphCommand;
use crate::command::remove_subgraph::RemoveSubgraphCommand;
use crate::error::IamError;
use crate::principal::Principal;
use crate::query::get_subgraph::GetSubgraphQuery;
use crate::query::list_subgraphs::SubgraphPage;

/// The property that names the service of a path or an argument.
const SERVICE_PROPERTY: &str = "service";

/// Registers `service` with the routing URL and the binding of `request` as `caller`; REST and
/// GraphQL share it.
///
/// The registration is read back, because a command returns no data.
///
/// # Errors
///
/// The problem of a refused request: 422 for a service, a routing URL or a path that breaks its
/// rule, for an upstream that is not a stored upstream of the service, or for subgraphs that do
/// not compose (`/problems/supergraph-composition-failed`), 403 for a caller without
/// `iam:upstream:credentials` that sets or changes the routing URL, 409 when the policy version
/// changes or the upstream is deleted concurrently, 500 for a storage failure.
pub(crate) async fn register_subgraph(
    state: &IamState,
    caller: &Principal,
    service: &str,
    request: RegisterSubgraphRequest,
) -> Result<SubgraphRegistrationParts, Problem> {
    let service = parse_service(service, SERVICE_PROPERTY)?;
    let upstream_id = request
        .upstream_id
        .as_deref()
        .map(parse_upstream)
        .transpose()?;
    let command = RegisterSubgraphCommand {
        change_id: ChangeId::from_uuid(state.uuid_generator.generate()),
        actor: caller.actor(),
        service: service.clone(),
        routing_url: request.routing_url,
        upstream_id,
        path: request.path,
    };
    state.command_bus.dispatch(command).await?;
    Ok(state
        .query_bus
        .ask(GetSubgraphQuery { service })
        .await?
        .ok_or(IamError::NotFound)?)
}

/// Removes the registration of `service` as `caller`; REST and GraphQL share it.
///
/// # Errors
///
/// The problem of a refused request: 422 for a service that is not a service name or for
/// subgraphs that do not compose, 404 for a service without a registration, 409 when the policy
/// version changes concurrently, 500 for a storage failure.
pub(crate) async fn remove_subgraph(
    state: &IamState,
    caller: &Principal,
    service: &str,
) -> Result<ServiceName, Problem> {
    let service = parse_service(service, SERVICE_PROPERTY)?;
    let command = RemoveSubgraphCommand {
        change_id: ChangeId::from_uuid(state.uuid_generator.generate()),
        actor: caller.actor(),
        service: service.clone(),
    };
    state.command_bus.dispatch(command).await?;
    Ok(service)
}

/// One page of subgraph registrations for validated parameters.
///
/// # Errors
///
/// The 422 problem of an invalid cursor, the 500 problem of a storage failure.
pub(crate) async fn list_subgraphs(
    state: &IamState,
    params: ListSubgraphsParams,
) -> Result<SubgraphPage, Problem> {
    Ok(state.query_bus.ask(params.into_query()?).await?)
}

/// Registers a subgraph.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without `iam:subgraph:write` or, for a new
/// or changed routing URL, without `iam:upstream:credentials`, 409 when the policy version changes
/// or the bound upstream is deleted concurrently, 422 for an invalid service, routing URL, path or
/// upstream or for subgraphs that do not compose, 500 when the storage fails.
#[utoipa::path(
    put,
    path = "/subgraphs/{service}",
    operation_id = "api_subgraphs_service_put",
    tag = "iam",
    summary = "Registers a subgraph.",
    description = "Registers the service as a Federation v2 subgraph with the URL the federation router calls for it and, optionally, the gateway upstream that serves it (`upstreamId`, which must serve the catalogue service of the subgraph) and the absolute `path` at which it does (`/graphql` when absent), or replaces the routing URL and the binding of its registration, and records an audit record that names the service. The change takes the next policy version. When the service has an active GraphQL version, the supergraph of every registered service is composed again with the registration in place and stored in the same change; subgraphs that do not compose answer 422 `/problems/supergraph-composition-failed` with the broken rules in `errors` and change nothing. A registration with the same routing URL and binding changes nothing. Needs `iam:subgraph:write`, and `iam:upstream:credentials` to set the routing URL of a new registration or to change it, because the federation router forwards the caller's credentials to the routing URL of every subgraph.",
    security(("bearerAuth" = [])),
    params(("service" = String, Path, description = "The registered service: a lower-case service name such as `billing`.")),
    request_body(content = RegisterSubgraphRequest, content_type = "application/json"),
    responses(
        (status = 200, description = "The stored registration.", body = SubgraphResponse),
        (status = 400, description = "Invalid input.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 403, description = "The caller lacks `iam:subgraph:write` or, to set or change the routing URL, `iam:upstream:credentials`.", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The policy version changed after the registration read it, or the bound upstream was deleted meanwhile; retry.", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "Request body too large.", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed: the service, the routing URL or the path breaks its rule, the `upstreamId` is not a stored upstream of the service, or the subgraphs do not compose (`/problems/supergraph-composition-failed`).", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn register(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    ApiPath(service): ApiPath<String>,
    ValidatedJson(body): ValidatedJson<RegisterSubgraphRequest>,
) -> Result<Json<SubgraphResponse>, Problem> {
    let registration = register_subgraph(&state, &caller, &service, body).await?;
    Ok(Json(SubgraphResponse::from(registration)))
}

/// Removes a subgraph.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without `iam:subgraph:write`, 404 for a
/// service without a registration, 409 when the policy version changes concurrently, 422 for an
/// invalid service or for subgraphs that do not compose, 500 when the storage fails.
#[utoipa::path(
    delete,
    path = "/subgraphs/{service}",
    operation_id = "api_subgraphs_service_delete",
    tag = "iam",
    summary = "Removes a subgraph.",
    description = "Removes the subgraph registration of the service and records an audit record that names the service. The change takes the next policy version. When the service has an active GraphQL version, the supergraph of the other registered services is composed again and stored in the same change; subgraphs that do not compose answer 422 `/problems/supergraph-composition-failed` with the broken rules in `errors` and change nothing. When no registered service keeps an active GraphQL version, the stored supergraph stays. Needs `iam:subgraph:write`.",
    security(("bearerAuth" = [])),
    params(("service" = String, Path, description = "The registered service: a lower-case service name such as `billing`.")),
    responses(
        (status = 200, description = "The registration was removed.", body = RemovedSubgraphResponse),
        (status = 400, description = "Invalid input.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 404, description = "The service has no registration.", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The policy version changed after the removal read it; retry.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The service is not a service name, or the subgraphs do not compose (`/problems/supergraph-composition-failed`).", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn remove(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    ApiPath(service): ApiPath<String>,
) -> Result<Json<RemovedSubgraphResponse>, Problem> {
    let removed = remove_subgraph(&state, &caller, &service).await?;
    Ok(Json(RemovedSubgraphResponse::from(&removed)))
}

/// Lists the subgraph registrations.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without `iam:subgraph:read`, 422 for invalid
/// parameters.
#[utoipa::path(
    get,
    path = "/subgraphs",
    operation_id = "api_subgraphs_get",
    tag = "iam",
    summary = "Retrieves the collection of subgraphs.",
    description = "Returns one page of subgraph registrations in the order of their services, with the `nextCursor` of the next page. Needs `iam:subgraph:read`.",
    security(("bearerAuth" = [])),
    params(ListSubgraphsParams),
    responses(
        (status = 200, description = "One page of subgraph registrations.", body = SubgraphPageResponse),
        (status = 400, description = "Invalid query parameter.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 422, description = "Validation failed.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(state): State<IamState>,
    CallerPrincipal(_caller): CallerPrincipal,
    ValidatedQuery(params): ValidatedQuery<ListSubgraphsParams>,
) -> Result<Json<SubgraphPageResponse>, Problem> {
    Ok(Json(SubgraphPageResponse::from(
        list_subgraphs(&state, params).await?,
    )))
}

#[cfg(test)]
mod tests;
