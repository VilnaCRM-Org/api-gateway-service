//! The router bypass of the federated routes (Story 8.6 of issue #27, FR-26, NFR-6, NFR-7).
//!
//! The decision of a federated request of one operation names the subgraph that answers it alone,
//! with the upstream and the path that the snapshot binds that subgraph to. While
//! `GATEWAY_FEDERATION_BYPASS` is on (the default), the pipeline sends such a request to that
//! upstream at that path instead of the router. The upstream is resolved from the snapshot by its
//! id, as the upstream of any route is, so the request is delivered with its Service, protocol,
//! timeouts, limits and `forwardCredentials`; the route keeps the body limit, the retry policy, the
//! request timeout and its flags, so the subgraph is asked for `Accept-Encoding: identity` and the
//! response is compressed at the edge as a router response is. The body forwarded is the one that
//! was authorized: a persisted query reaches the subgraph as its resolved document, never as a
//! hash.
//!
//! A binding whose upstream the snapshot does not hold, or whose path makes no request target,
//! sends the request to the router instead, with a warning: the router reads the same supergraph
//! and answers the operation the slower way, so a broken binding costs latency, never
//! availability. A resolved upstream that has no endpoint answers 502 as any route does; the
//! request is not sent to the router afterwards.
//!
//! Every forwarded request of a federated route counts once in [`FEDERATED_REQUESTS_METRIC`] by
//! its `path`: `router` or `bypass`.

use axum::http::Uri;
use iam_application::BypassTarget;
use iam_domain::{PolicySnapshot, RouteState, UpstreamTarget};

use super::target_of;

/// The forwarded requests of the federated routes, by `path`: `router` or `bypass`.
pub const FEDERATED_REQUESTS_METRIC: &str = "iam_gateway_federated_requests_total";

/// Where a request of `route` that the decision lets bypass the router goes: the target over the
/// upstream that `bypass` names and the path of its binding. `None` without a bypass target, and
/// when the binding cannot be followed, which is logged: the request then goes to the router.
pub(super) fn bypassed(
    snapshot: &dyn PolicySnapshot,
    route: &RouteState,
    bypass: Option<BypassTarget>,
) -> Option<(UpstreamTarget, Uri)> {
    let bypass = bypass?;
    let resolved = resolve(snapshot, route, &bypass);
    if resolved.is_none() {
        fell_back(&bypass);
    }
    resolved
}

/// Logs that the binding of `bypass` cannot be followed, so the request goes to the router.
fn fell_back(bypass: &BypassTarget) {
    let subgraph = bypass.owner.as_str();
    let path = bypass.binding.path.as_str();
    tracing::warn!(
        subgraph,
        upstream_id = %bypass.binding.upstream_id,
        path,
        "the binding of a bypassed subgraph names no upstream of the snapshot or no valid path: \
         the operation goes to the router"
    );
}

/// The target over the bound upstream and the request target of the bound path; `None` when the
/// snapshot holds no such upstream or the path makes no request target.
fn resolve(
    snapshot: &dyn PolicySnapshot,
    route: &RouteState,
    bypass: &BypassTarget,
) -> Option<(UpstreamTarget, Uri)> {
    let upstream = snapshot.upstream_by_id(bypass.binding.upstream_id)?;
    let uri = bypass.binding.path.as_str().parse().ok()?;
    Some((target_of(upstream, route).bypassing_router(), uri))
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
