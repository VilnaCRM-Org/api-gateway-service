//! REST handlers of the policy status and the propagation wait, and the use-case calls that the
//! GraphQL resolvers share (FR-82, FR-83).
//!
//! A handler takes the IAM state and the problem-aware extractors only. The operations need their
//! catalogue keys, which the access guard enforces from its rule table.

pub mod dto;

use axum::Json;
use axum::extract::State;
use shared_application::http::{ApiPath, Problem};

use super::IamState;
use super::extract::CallerPrincipal;
use crate::error::IamError;
use crate::query::get_policy_status::{GetPolicyStatusQuery, PolicyStatus};
use crate::query::get_policy_version_propagation::{
    GetPolicyVersionPropagationQuery, PolicyPropagation,
};
use dto::{PolicyPropagationResponse, PolicyStatusResponse};

/// The policy version of a path.
///
/// # Errors
///
/// [`IamError::Invalid`] with a violation of `version` when the text is not a whole number.
pub(crate) fn parse_policy_version(text: &str) -> Result<i64, IamError> {
    text.parse::<i64>().map_err(|_error| {
        IamError::invalid_property(
            "version",
            "This value is not a valid policy version.",
            "integer",
        )
    })
}

/// The policy status now.
///
/// # Errors
///
/// The 503 problem of unreadable Kafka metadata or pod list, the 500 problem of a storage
/// failure.
pub(crate) async fn read_policy_status(state: &IamState) -> Result<PolicyStatus, Problem> {
    Ok(state.query_bus.ask(GetPolicyStatusQuery).await?)
}

/// Waits for the pods to enforce the published policy `version`.
///
/// # Errors
///
/// The 422 problem of a version that is not published, the 503 problem of an unreadable pod list,
/// the 500 problem of a storage failure.
pub(crate) async fn wait_for_policy_version(
    state: &IamState,
    version: i64,
) -> Result<PolicyPropagation, Problem> {
    Ok(state
        .query_bus
        .ask(GetPolicyVersionPropagationQuery { version })
        .await?)
}

/// Reads the policy status.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without the catalogue key of the operation,
/// 503 when the Kafka metadata or the gateway pods cannot be read.
#[utoipa::path(
    get,
    path = "/policy-status",
    operation_id = "api_policy_status_get",
    tag = "iam",
    summary = "Retrieves the propagation status of the policy.",
    description = "Returns the committed policy version, the published version and its offset in the state topic, the log epoch, the age of the oldest outbox row that Kafka did not acknowledge, the lag of the User service consumer and, per gateway pod, the applied version and the age of its freshness proof. A status whose Kafka metadata or pod list cannot be read is a 503.",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The policy status.", body = PolicyStatusResponse),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 403, description = "The caller lacks the permission of the operation.", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The Kafka metadata or the gateway pods cannot be read.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn get_status(
    State(state): State<IamState>,
    CallerPrincipal(_caller): CallerPrincipal,
) -> Result<Json<PolicyStatusResponse>, Problem> {
    let status = read_policy_status(&state).await?;
    Ok(Json(PolicyStatusResponse::from(&status)))
}

/// Waits for a published policy version to reach the gateway pods.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without the catalogue key of the operation,
/// 422 for a version that is not published or not a whole number, 503 when the pods cannot be
/// listed.
#[utoipa::path(
    get,
    path = "/policy-versions/{version}/propagation",
    operation_id = "api_policy_versions_version_propagation_get",
    tag = "iam",
    summary = "Waits for a policy version to reach the gateway pods.",
    description = "Waits as the write in `propagated` mode does for a published policy version: `complete` once every gateway pod enforces it, `bounded` with the pod counts when the bound of `FRESHNESS_HARD_BOUND` plus `SYNC_FENCE_MARGIN` passed first. A version that is not published yet is a 422.",
    security(("bearerAuth" = [])),
    params(("version" = i64, Path, minimum = 0, description = "The policy version")),
    responses(
        (status = 200, description = "The outcome of the wait.", body = PolicyPropagationResponse),
        (status = 400, description = "Invalid version.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 403, description = "The caller lacks the permission of the operation.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The version is not published or not a whole number.", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The gateway pods cannot be listed.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn get_propagation(
    State(state): State<IamState>,
    CallerPrincipal(_caller): CallerPrincipal,
    ApiPath(version): ApiPath<String>,
) -> Result<Json<PolicyPropagationResponse>, Problem> {
    let propagation = wait_for_policy_version(&state, parse_policy_version(&version)?).await?;
    Ok(Json(PolicyPropagationResponse::from(&propagation)))
}

#[cfg(test)]
mod tests;
