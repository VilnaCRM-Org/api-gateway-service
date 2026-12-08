//! `GATEWAY_ROUTER_READY_PATH`: the readiness endpoint of the federation router sidecar, which the
//! startup and readiness probes of the gateway also require to answer 2xx when
//! `GATEWAY_ROUTER_URL` names a router (Story 5.7 of issue #27).
//!
//! The default is `/readiness`, the route of Hive Router that answers 503 until a supergraph is
//! loaded (`docs/spikes/27-federation-router.md`); `/health` is its liveness route, which answers
//! 200 as soon as the process listens.

use axum::http::uri::PathAndQuery;

use super::Parsed;

/// The readiness route of Hive Router.
const DEFAULT_ROUTER_READY_PATH: &str = "/readiness";

/// The reason of a value that is no absolute path.
const NOT_A_READY_PATH: &str =
    "must be an absolute path that starts with / and carries no fragment";

/// `GATEWAY_ROUTER_READY_PATH`: the path, with an optional query, trimmed; `/readiness` when
/// empty or unset.
pub(super) fn router_ready_path(raw: Option<&str>) -> Parsed<PathAndQuery> {
    let path = raw
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .unwrap_or(DEFAULT_ROUTER_READY_PATH);
    path.parse::<PathAndQuery>()
        .ok()
        .filter(|parsed| path.starts_with('/') && parsed.as_str() == path)
        .ok_or_else(|| NOT_A_READY_PATH.to_owned())
}
