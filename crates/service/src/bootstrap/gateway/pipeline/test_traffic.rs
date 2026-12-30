//! Test traffic in the pipeline (platform stories S37.5 and S37.17, ADR 0042).
//!
//! The tokens are judged before anything else. A token that is not accepted is 403. An accepted
//! shadow token sends the request to the Service `<name>-canary` of the upstream that the route
//! names. A request of the QA agents may change data only with an account of the synthetic tenant
//! of that service. Every answer to a request with a token is `no-store`, and no header `x-vilna-*`
//! passes the gateway in either direction.

use std::sync::Arc;

use axum::http::header::{CACHE_CONTROL, UPGRADE};
use axum::http::request::Parts;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_application::{Principal, RateLimitGate};
use iam_domain::{ForwardError, HttpMethod, IamGatewaySeed, UpstreamTarget};
use shared_application::http::Problem;

use super::{Matched, Pipeline, Refusal, connection_limit, rate_limit};
use crate::bootstrap::gateway::test_traffic::{Mark, TestRequest};

/// The `type` of the 403 problem of a test token that is not accepted.
pub const TYPE_TEST_TOKEN_REJECTED: &str = "/problems/test_token_rejected";

/// The `type` of the 403 problem of a write of the QA agents outside a synthetic tenant.
pub const TYPE_SYNTHETIC_TENANT_REQUIRED: &str = "/problems/synthetic_tenant_required";

/// The start of every header that only the platform sets.
pub(super) const PLATFORM_HEADERS: &str = "x-vilna-";

/// The headers that a cache at the edge reads before `Cache-Control`.
const EDGE_CACHE_HEADERS: [&str; 3] = [
    "cdn-cache-control",
    "cloudflare-cdn-cache-control",
    "surrogate-control",
];

/// The mark that [`Pipeline::handle_traced`] left on the request.
fn mark_of(parts: &Parts) -> Mark {
    parts.extensions.get::<Mark>().copied().unwrap_or_default()
}

/// The accepted test request, or none for a visitor.
fn test_request(parts: &Parts) -> Option<TestRequest> {
    match mark_of(parts) {
        Mark::Test(request) => Some(request),
        Mark::Visitor | Mark::Refused => None,
    }
}

/// Refuses a request with a token that is not accepted. The flood guard of its address comes first,
/// so that guessing costs no more than any other request.
pub(super) fn token(gate: Option<&Arc<RateLimitGate>>, parts: &Parts) -> Result<(), Refusal> {
    if mark_of(parts) != Mark::Refused {
        return Ok(());
    }
    connection_limit::address(parts)?;
    rate_limit::guard(gate, parts)?;
    Err(Refusal::TestToken)
}

/// Refuses a GraphQL socket with a token: the gateway does not send its operations to the new
/// version, and for the QA agents it does not tell its reads from its writes.
pub(super) fn socket(parts: &Parts) -> Result<(), Refusal> {
    match test_request(parts) {
        None => Ok(()),
        Some(request) if request.qa => Err(Refusal::SyntheticTenant),
        Some(_shadow) => Err(Refusal::Failed(ForwardError::NoEndpoint)),
    }
}

/// Refuses a write of the QA agents unless the caller is an account of the synthetic tenant of the
/// service. The gateway cannot see the tenant of a record, so the account decides. A write without
/// a caller, to IAM itself or on a federated route, which can change data of every service, is
/// always refused.
pub(super) fn write(
    pipeline: &Pipeline,
    matched: &Matched<'_>,
    principal: Option<&Principal>,
) -> Result<(), Refusal> {
    let qa = test_request(matched.parts).is_some_and(|request| request.qa);
    if !qa || reads(matched) {
        return Ok(());
    }
    let service = matched.route.fields.service();
    let synthetic = !matched.route.fields.flags().federated()
        && !is_iam(matched)
        && principal.is_some_and(|principal| {
            pipeline
                .test_traffic
                .is_synthetic(service, principal.subject())
        });
    if synthetic {
        return Ok(());
    }
    tracing::warn!(target_service = %service, "a write of the QA agents outside a synthetic tenant was refused");
    Err(Refusal::SyntheticTenant)
}

/// Whether the request can change nothing. A `POST` never counts as a read, a GraphQL query
/// included, and neither does an upgrade, whose messages the gateway does not read.
fn reads(matched: &Matched<'_>) -> bool {
    matches!(
        matched.request.method,
        HttpMethod::Get | HttpMethod::Head | HttpMethod::Options
    ) && !matched.parts.headers.contains_key(UPGRADE)
}

fn is_iam(matched: &Matched<'_>) -> bool {
    matched
        .request
        .snapshot
        .upstream_by_id(matched.route.fields.upstream_id())
        .is_some_and(|upstream| upstream.name.as_str() == IamGatewaySeed::UPSTREAM_NAME)
}

/// The target of the request: the new version for a shadow token. The router of federated routes
/// cannot reach a new version, so such a request has no endpoint and never passes as a success of the
/// old one.
pub(super) fn destination(
    parts: &Parts,
    target: UpstreamTarget,
) -> Result<UpstreamTarget, Refusal> {
    if !test_request(parts).is_some_and(|request| request.canary) {
        return Ok(target);
    }
    if target.via_router() {
        return Err(Refusal::Failed(ForwardError::NoEndpoint));
    }
    Ok(target.into_canary())
}

/// Removes the headers of the platform from an answer, and forbids to store the answer to a
/// request with a token.
pub(super) fn seal(response: &mut Response, mark: Mark) {
    let headers = response.headers_mut();
    let named: Vec<HeaderName> = headers
        .keys()
        .filter(|name| name.as_str().starts_with(PLATFORM_HEADERS))
        .cloned()
        .collect();
    for name in named {
        headers.remove(name);
    }
    if mark != Mark::Visitor {
        for name in EDGE_CACHE_HEADERS {
            headers.remove(name);
        }
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
}

/// The answer to a token that is not accepted.
pub(super) fn token_rejected() -> Response {
    Problem {
        r#type: TYPE_TEST_TOKEN_REJECTED,
        ..Problem::new(StatusCode::FORBIDDEN).with_detail("The test token is not accepted.")
    }
    .into_response()
}

/// The answer to a write of the QA agents outside a synthetic tenant.
pub(super) fn tenant_required() -> Response {
    Problem {
        r#type: TYPE_SYNTHETIC_TENANT_REQUIRED,
        ..Problem::new(StatusCode::FORBIDDEN)
            .with_detail("A request with a QA token may change data of a synthetic tenant only.")
    }
    .into_response()
}

#[cfg(test)]
mod tests;
