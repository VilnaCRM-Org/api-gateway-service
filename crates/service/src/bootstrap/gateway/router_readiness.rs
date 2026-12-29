//! The readiness of the router sidecar, as the probes of the pod see it (Story 5.7 of issue #27,
//! FR-32, NFR-19).
//!
//! With `GATEWAY_ROUTER_URL` set, `/internal/ready` and `/internal/startup` also require the
//! router to answer `GET <GATEWAY_ROUTER_READY_PATH>` with a 2xx status over the loopback within
//! [`ROUTER_CHECK_TIMEOUT`]. [`RouterReadiness`] asks the router at most once per
//! [`ROUTER_CHECK_INTERVAL`] whatever the probe rate: the last answer is kept for that long, and
//! probes that arrive while a check runs wait for it and share its answer. `/ping` never asks.

use std::fmt::Debug;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::uri::PathAndQuery;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::sync::Mutex;
use tokio::time::Instant;
use tokio::time::error::Elapsed;

use super::upstream::HyperUpstreamForwarder;

/// The longest the router may take to answer its readiness request before the check fails.
pub const ROUTER_CHECK_TIMEOUT: Duration = Duration::from_millis(500);

/// How long the answer of one check stands: the router is asked at most once in this interval.
pub const ROUTER_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// The detail of the 503 problem of a probe whose router is not ready.
pub const ROUTER_NOT_READY: &str = "the federation router is not ready";

/// Asks the router once whether it is ready.
#[async_trait]
pub trait RouterProbe: Send + Sync + Debug {
    /// Whether the router answered its readiness request with a 2xx status.
    async fn answers_ready(&self) -> bool;
}

/// The probe of production: `GET path` on the router of the forwarder, over its pooled client.
#[derive(Debug)]
pub struct ForwarderRouterProbe {
    forwarder: Arc<HyperUpstreamForwarder>,
    path: PathAndQuery,
}

impl ForwarderRouterProbe {
    /// The probe of `path` on the router of `forwarder`.
    #[must_use]
    pub const fn new(forwarder: Arc<HyperUpstreamForwarder>, path: PathAndQuery) -> Self {
        Self { forwarder, path }
    }

    async fn ask(&self) -> bool {
        self.forwarder.router_ready(&self.path).await
    }
}

#[async_trait]
impl RouterProbe for ForwarderRouterProbe {
    async fn answers_ready(&self) -> bool {
        self.ask().await
    }
}

fn not_in_time(elapsed: &Elapsed) -> bool {
    let failure = DependencyFailure::caused_by("router.ready", Dependency::Upstream, elapsed)
        .or_kind(ErrorKind::Timeout)
        .after(ROUTER_CHECK_TIMEOUT);
    log_failure!(WARN, failure, ROUTER_NOT_READY);
    false
}

/// The answer of the last check and when that check began.
#[derive(Debug, Clone, Copy)]
struct Checked {
    at: Instant,
    ready: bool,
}

/// The readiness of the router, checked at most once per [`ROUTER_CHECK_INTERVAL`].
#[derive(Debug)]
pub struct RouterReadiness {
    probe: Arc<dyn RouterProbe>,
    last: Mutex<Option<Checked>>,
    started: AtomicBool,
}

impl RouterReadiness {
    /// The readiness that `probe` checks.
    #[must_use]
    pub fn new(probe: Arc<dyn RouterProbe>) -> Self {
        Self {
            probe,
            last: Mutex::new(None),
            started: AtomicBool::new(false),
        }
    }

    /// Whether the router is ready: the answer of a check that began less than
    /// [`ROUTER_CHECK_INTERVAL`] ago, or else of a new check, which fails when the router does not
    /// answer within [`ROUTER_CHECK_TIMEOUT`]. Concurrent callers wait for one check.
    pub async fn is_ready(&self) -> bool {
        let mut last = self.last.lock().await;
        let now = Instant::now();
        if let Some(checked) =
            last.filter(|checked| now.duration_since(checked.at) < ROUTER_CHECK_INTERVAL)
        {
            return checked.ready;
        }
        let ready = tokio::time::timeout(ROUTER_CHECK_TIMEOUT, self.probe.answers_ready())
            .await
            .unwrap_or_else(|elapsed| not_in_time(&elapsed));
        *last = Some(Checked { at: now, ready });
        ready
    }

    /// Whether the router has been ready once: the startup probe passes for good after the first
    /// check that found it ready, as the startup of the pod does.
    pub async fn has_started(&self) -> bool {
        if self.started.load(Ordering::Acquire) {
            return true;
        }
        let ready = self.is_ready().await;
        if ready {
            self.started.store(true, Ordering::Release);
        }
        ready
    }
}

#[cfg(test)]
mod tests;
