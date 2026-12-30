//! The router bypass of the federated routes (Story 8.6 of issue #27, FR-26, NFR-6, NFR-7).
//!
//! The decision of a federated request of one operation names the subgraph that answers it alone,
//! with the upstream and the path that the snapshot binds that subgraph to. While
//! `GATEWAY_FEDERATION_BYPASS` is on (the default), the pipeline sends such a request to that
//! upstream at that path instead of the router. The upstream is resolved from the snapshot by its
//! id, as the upstream of any route is, so the request is delivered with its Service, protocol,
//! timeouts and limits; the route keeps the body limit, the retry policy, the request timeout and
//! its flags, so the subgraph is asked for `Accept-Encoding: identity` and the response is
//! compressed at the edge as a router response is. The body forwarded is the one that was
//! authorized: a persisted query reaches the subgraph as its resolved document, never as a hash.
//! Only a body of one JSON object bypasses the router; a JSON array, even of one operation, goes
//! to the router.
//!
//! The bypass forwards nothing that the router path would not (security audit of Stories 8.5 and
//! 8.6): the request keeps only the headers the router propagates and those its body needs, the
//! answer keeps only the headers of its body (module `headers`) and has every error message
//! masked as the router masks it (module `masking`), and the caller's credentials go
//! only when both the upstream of the route, which the router path sends them to, and the bound
//! upstream have `forwardCredentials`.
//!
//! A binding whose upstream the snapshot does not hold, whose upstream serves another catalogue
//! service than the subgraph (an upstream edit cannot redirect bypassed traffic), or whose path
//! makes no request target, sends the request to the router instead, with one warning per
//! subgraph and policy version: the router reads the same supergraph and answers the operation the
//! slower way, so a broken binding costs latency, never availability. A resolved upstream that has
//! no endpoint answers 502 as any route does; the request is not sent to the router afterwards.
//!
//! A request bypasses the router only when its `variables` are absent or an object whose members
//! the router would coerce to the variables the operation declares (QA-3 of issue #27): the JSON
//! values are read here and checked against the declared types that the target carries.
//!
//! Every forwarded request of a federated route counts once in [`FEDERATED_REQUESTS_METRIC`] by
//! its `path`: `router` or `bypass`.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use axum::http::Uri;
use axum::response::Response;
use iam_application::{BypassTarget, VariableValue, VariableValues};
use iam_domain::{
    ForwardError, PolicySnapshot, RouteState, ServiceName, UpstreamState, UpstreamTarget,
};
use serde_json::{Map, Value};

use super::target_of;

pub(super) mod headers;
mod masking;

pub(super) use masking::Masking;

/// The forwarded requests of the federated routes, by `path`: `router` or `bypass`.
pub const FEDERATED_REQUESTS_METRIC: &str = "iam_gateway_federated_requests_total";

/// The federated route a request matched: the snapshot it is decided on, the route and the
/// upstream of the route, which the router path forwards to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Routed<'request> {
    pub(super) snapshot: &'request dyn PolicySnapshot,
    pub(super) route: &'request RouteState,
    pub(super) router: &'request UpstreamState,
}

/// Where a request that bypasses the router goes, and the subgraph it is sent for.
#[derive(Debug)]
pub(super) struct Bypassed {
    pub(super) target: UpstreamTarget,
    pub(super) uri: Uri,
    pub(super) subgraph: ServiceName,
}

/// Why the binding of a bypass target cannot be followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unfollowable {
    /// The snapshot holds no upstream of the bound id.
    UnknownUpstream,
    /// The bound upstream serves another catalogue service than the subgraph.
    OtherService,
    /// The bound path makes no request target; a registered path always does.
    InvalidPath,
}

impl Unfollowable {
    /// The word of the reason in the log.
    const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownUpstream => "unknown_upstream",
            Self::OtherService => "other_service",
            Self::InvalidPath => "invalid_path",
        }
    }
}

/// The subgraphs whose fallback to the router was logged on the newest policy version a request
/// was decided on, so a broken binding is logged once per subgraph and version rather than on
/// every request. A request decided on an older version logs nothing.
#[derive(Debug, Default)]
pub(super) struct Fallbacks {
    logged: Mutex<(i64, HashSet<ServiceName>)>,
}

impl Fallbacks {
    /// Whether the fallback of `subgraph` on the policy version `version` is the first one.
    fn first(&self, version: i64, subgraph: &ServiceName) -> bool {
        let mut logged = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        let (newest, subgraphs) = &mut *logged;
        if version > *newest {
            *newest = version;
            subgraphs.clear();
        }
        let first = version == *newest && subgraphs.insert(subgraph.clone());
        drop(logged);
        first
    }
}

/// Where a request of `routed` that the decision lets bypass the router goes: the target over the
/// upstream that `bypass` names and the path of its binding. `None` without a bypass target, and
/// when the binding cannot be followed, which `fallbacks` logs: the request then goes to the
/// router.
pub(super) fn bypassed(
    routed: &Routed<'_>,
    bypass: Option<BypassTarget>,
    fallbacks: &Fallbacks,
) -> Option<Bypassed> {
    let bypass = bypass?;
    match resolve(routed, &bypass) {
        Ok((target, uri)) => Some(Bypassed {
            target,
            uri,
            subgraph: bypass.owner,
        }),
        Err(reason) => {
            if fallbacks.first(routed.snapshot.version().value(), &bypass.owner) {
                fell_back(&bypass, reason);
            }
            None
        }
    }
}

/// Whether the router would coerce `variables`, the `variables` member of a request of one
/// operation or `None` without one, to the variables the operation of `target` declares; `null`
/// and every value that is not an object keep the router.
pub(super) fn variables_fit(target: &BypassTarget, variables: Option<&Value>) -> bool {
    match variables {
        None => target.variables.accept(None),
        Some(Value::Object(members)) => target.variables.accept(Some(&Members(members))),
        Some(_other) => false,
    }
}

/// The members of a `variables` object.
#[derive(Debug)]
struct Members<'a>(&'a Map<String, Value>);

impl VariableValues for Members<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn value(&self, name: &str) -> Option<VariableValue> {
        self.0.get(name).map(variable_value)
    }
}

/// What the router's coercion reads of the JSON value `value`.
fn variable_value(value: &Value) -> VariableValue {
    match value {
        Value::Null => VariableValue::Null,
        Value::Bool(_) => VariableValue::Boolean,
        Value::Number(number) => number
            .as_i64()
            .map_or(VariableValue::Number, VariableValue::Integer),
        Value::String(_) => VariableValue::String,
        Value::Array(_) | Value::Object(_) => VariableValue::Other,
    }
}

/// Logs that the binding of `bypass` cannot be followed, so the request goes to the router.
fn fell_back(bypass: &BypassTarget, reason: Unfollowable) {
    let subgraph = bypass.owner.as_str();
    let path = bypass.binding.path.as_str();
    let upstream_id = bypass.binding.upstream_id;
    let message = "the binding of a bypassed subgraph cannot be followed: the operation goes to the \
                   router";
    let reason = reason.as_str();
    tracing::warn!(subgraph, %upstream_id, upstream_path = path, reason, "{message}");
}

/// The target over the bound upstream and the request target of the bound path, or why the
/// binding cannot be followed. The caller's credentials go only when the upstream of the route
/// forwards them too.
fn resolve(
    routed: &Routed<'_>,
    bypass: &BypassTarget,
) -> Result<(UpstreamTarget, Uri), Unfollowable> {
    let upstream = routed
        .snapshot
        .upstream_by_id(bypass.binding.upstream_id)
        .ok_or(Unfollowable::UnknownUpstream)?;
    if *upstream.settings.catalog_service() != bypass.owner {
        return Err(Unfollowable::OtherService);
    }
    let uri = bypass
        .binding
        .path
        .as_str()
        .parse()
        .ok()
        .ok_or(Unfollowable::InvalidPath)?;
    let target = target_of(upstream, routed.route)
        .with_credentials_only_if(routed.router.settings.forward_credentials())
        .bypassing_router();
    Ok((target, uri))
}

/// What the forwarder answered: when the request bypassed the router, the subgraph's answer with
/// only the headers of its body and its error messages masked as the router masks them, or 502
/// when it cannot be inspected; any other answer as it came.
pub(super) async fn answered(
    masking: Option<Masking>,
    forwarded: Result<Response, ForwardError>,
) -> Result<Response, ForwardError> {
    match (masking, forwarded) {
        (Some(masking), Ok(response)) => {
            masking::mask(&masking, headers::restrict_response(response)).await
        }
        (_masking, forwarded) => forwarded,
    }
}

/// Counts one forwarded request of a federated route by the path it takes; any other request
/// counts nothing.
pub(super) fn count(target: &UpstreamTarget) {
    if let Some(path) = path_of(target) {
        counted(path);
    }
}

/// The `path` label of a request to `target`: `router` or `bypass` for a federated route, `None`
/// for any other.
const fn path_of(target: &UpstreamTarget) -> Option<&'static str> {
    if target.bypasses_router() {
        Some("bypass")
    } else if target.via_router() {
        Some("router")
    } else {
        None
    }
}

/// The metric event of one forwarded federated request on `path`.
fn counted(path: &'static str) {
    tracing::info!(target: "metrics", metric = FEDERATED_REQUESTS_METRIC, path);
}

#[cfg(test)]
mod tests;
