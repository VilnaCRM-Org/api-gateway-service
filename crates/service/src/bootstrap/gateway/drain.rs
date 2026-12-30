//! The drain of the gateway pod (Story 15.2, FR-86).
//!
//! Endpoint removal and the deregistration of the NLB target are asynchronous, so a pod that is
//! about to stop must leave the load balancer before it stops accepting connections. The preStop
//! hook `service drain` calls `GET /internal/drain` on the probe listener over loopback. The
//! endpoint flips the [`ReadinessGate`] at once: `/internal/ready` answers 503, the public listener
//! sends `GOAWAY` on its HTTP/2 connections and `Connection: close` on its HTTP/1.1 responses, and
//! connections that still arrive are served. The endpoint answers after `DRAIN_PROPAGATION_DELAY`.
//!
//! Only the loopback peers `127.0.0.1` and `::1` may drain the pod; every other peer gets 403
//! and the readiness stays as it was, so no other pod can drain the gateway. SIGTERM, which the
//! kubelet sends after the hook returned, then ends the process (see [`retire_spread`]).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use iam_application::ReadinessGate;
use iam_domain::ClientNetwork;
use shared_application::http::Problem;
use tokio::sync::watch;

/// Over how long the streams of a pod that shuts down are closed (Story 15.2).
pub const RETIRE_SPREAD: Duration = Duration::from_secs(5);

/// The spread of the close of the streams for a grace period of `grace`: [`RETIRE_SPREAD`], and
/// at most half of the grace period, so that the last stream still has time to say goodbye.
#[must_use]
pub fn retire_spread(grace: Duration) -> Duration {
    RETIRE_SPREAD.min(grace.checked_div(2).unwrap_or(Duration::ZERO))
}

/// Whether `peer` is the loopback address of either family. An IPv4 address mapped into IPv6
/// counts as the IPv4 address it carries.
#[must_use]
pub fn is_loopback(peer: SocketAddr) -> bool {
    match peer.ip().to_canonical() {
        IpAddr::V4(address) => address == Ipv4Addr::LOCALHOST,
        IpAddr::V6(address) => address == Ipv6Addr::LOCALHOST,
    }
}

/// What `/internal/drain` drives: the readiness of the pod and how long the call takes.
#[derive(Debug)]
pub struct Drain {
    gate: Arc<ReadinessGate>,
    delay: Duration,
    stopping: watch::Receiver<bool>,
}

impl Drain {
    /// The drain of the pod whose readiness is `gate`, which answers after `delay` or when the
    /// pod stops, whichever comes first.
    #[must_use]
    pub fn new(
        gate: Arc<ReadinessGate>,
        delay: Duration,
        stopping: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            gate,
            delay,
            stopping,
        })
    }

    /// Takes the pod out of the load balancer and waits for the removal to propagate.
    pub async fn run(&self) {
        self.gate.begin_drain();
        log_draining(self.delay);
        tokio::select! {
            () = tokio::time::sleep(self.delay) => {}
            () = stopped(self.stopping.clone()) => {}
        }
        log_drained();
    }
}

/// Completes when the stop flag is set or its sender is gone.
async fn stopped(mut stopping: watch::Receiver<bool>) {
    // log-policy: a flag without a sender means the same: stop
    drop(stopping.wait_for(|stopping| *stopping).await);
}

/// `router` with `/internal/drain` added.
pub fn with_drain(router: Router, drain: Arc<Drain>) -> Router {
    router.route("/internal/drain", get(drain_pod).with_state(drain))
}

/// `GET /internal/drain`: 200 once the delay passed, 403 for a peer that is not loopback.
async fn drain_pod(
    State(drain): State<Arc<Drain>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Response {
    if !is_loopback(peer) {
        log_refused(peer);
        return Problem::new(StatusCode::FORBIDDEN)
            .with_detail("Only the pod itself may drain it.")
            .into_response();
    }
    drain.run().await;
    "drained".into_response()
}

fn log_draining(delay: Duration) {
    let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
    let message = "draining: readiness off, connections told to leave";
    tracing::info!(delay_ms, "{message}");
}

fn log_drained() {
    tracing::info!("drain delay over");
}

fn log_refused(peer: SocketAddr) {
    let peer_network = ClientNetwork::from(peer.ip());
    tracing::warn!(%peer_network, "a drain request from a peer that is not loopback was refused");
}

#[cfg(test)]
mod tests;
