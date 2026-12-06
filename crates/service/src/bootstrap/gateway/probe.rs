//! The probe router, on `GATEWAY_PROBE_LISTEN`.
//!
//! `/ping` answers while the process runs and touches no dependency (FR-54). With the probes of
//! Story 9.7 ([`router_with_probes`]) it is the liveness probe of the tokio watchdog, and
//! `/internal/startup` and `/internal/ready` join it, each answering 200, or 503 with a problem
//! document that names the condition that does not hold. `/metrics` (Story 16.2) renders the
//! registry of the data plane in the Prometheus text format on both routers; `/internal/drain`
//! belongs to the internal listener (Story 15.2). With the router sidecar of Story 5.7 of issue #27
//! ([`router_with_sidecar`]), startup and readiness also require the [`RouterReadiness`] of the
//! router, which `/ping` never asks.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use iam_application::PodProbes;
use shared_application::http::Problem;
use shared_application::http::fallback::{method_not_allowed, not_found};

use super::metrics::{self, Plane};
use super::router_readiness::{ROUTER_NOT_READY, RouterReadiness};
use crate::http::ping::ping;

/// The router of the probe listener without the probes of the pod: `/ping` answers while the
/// process runs and `/metrics` renders the metrics of the gateway.
pub fn router() -> Router {
    Router::new()
        .route("/ping", get(ping))
        .route("/metrics", metrics::route(Plane::Gateway))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
}

/// The router of the probe listener over `probes`: liveness on `/ping`, startup on
/// `/internal/startup`, readiness on `/internal/ready` and the metrics on `/metrics`.
pub fn router_with_probes(probes: Arc<PodProbes>) -> Router {
    router_with_sidecar(probes, None)
}

/// The same router whose startup and readiness also require the `router` sidecar to be ready, when
/// `GATEWAY_ROUTER_URL` names one; `None` leaves them as [`router_with_probes`] has them.
pub fn router_with_sidecar(probes: Arc<PodProbes>, router: Option<Arc<RouterReadiness>>) -> Router {
    Router::new()
        .route("/ping", get(live))
        .route("/internal/startup", get(started))
        .route("/internal/ready", get(ready))
        .route("/metrics", metrics::route(Plane::Gateway))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(Probes {
            pod: probes,
            router,
        })
}

/// What the probes read: the pod and, with a router sidecar, its readiness.
#[derive(Debug, Clone)]
struct Probes {
    pod: Arc<PodProbes>,
    router: Option<Arc<RouterReadiness>>,
}

impl Probes {
    /// Whether the router has been ready once; `true` without a router.
    async fn router_started(&self) -> bool {
        match &self.router {
            Some(router) => router.has_started().await,
            None => true,
        }
    }

    /// Whether the router is ready now; `true` without a router.
    async fn router_ready(&self) -> bool {
        match &self.router {
            Some(router) => router.is_ready().await,
            None => true,
        }
    }
}

/// 503 with a problem document whose detail says what does not hold.
fn unavailable(detail: String) -> Response {
    Problem::new(StatusCode::SERVICE_UNAVAILABLE)
        .with_detail(detail)
        .into_response()
}

async fn live(State(probes): State<Probes>) -> Response {
    if probes.pod.live() {
        ping().await.into_response()
    } else {
        unavailable("The watchdog has not ticked for 10 seconds.".to_owned())
    }
}

/// The pod's own conditions first, so a pod that is not started never asks the router.
async fn started(State(probes): State<Probes>) -> Response {
    if let Err(reason) = probes.pod.startup() {
        return unavailable(reason.to_string());
    }
    if probes.router_started().await {
        "started".into_response()
    } else {
        unavailable(ROUTER_NOT_READY.to_owned())
    }
}

/// The pod's own conditions first, so a pod that is not ready never asks the router.
async fn ready(State(probes): State<Probes>) -> Response {
    if let Err(reason) = probes.pod.ready() {
        return unavailable(reason.to_string());
    }
    if probes.router_ready().await {
        "ready".into_response()
    } else {
        unavailable(ROUTER_NOT_READY.to_owned())
    }
}

#[cfg(test)]
mod tests;
