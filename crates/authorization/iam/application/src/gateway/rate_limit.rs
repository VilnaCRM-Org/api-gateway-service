//! The rate-limit step of the gateway pipeline (FR-63, FR-65).
//!
//! The pipeline asks the [`RateLimitGate`] twice. Before authentication the gate decides the
//! policies of the route that count by the client address or by the route; after authentication
//! those that count by the subject. A request that authentication refuses therefore never reaches
//! a subject counter. A route without a rate policy never reaches the shared store.
//!
//! Every call of the shared store is bounded by `RATE_LIMIT_STORE_TIMEOUT`, measured on the boot
//! clock. A call that fails or times out is decided by the fallback bucket of the local limiter
//! under the conservative limit of the policy (`limit / N_ready` for `fallback = divided`, the
//! full limit for `full`, `N_ready` being the ready endpoints of `iam-gateway-peers`), so a store
//! problem never answers 503 and never changes who is authorized.
//!
//! After five consecutive failures or timeouts the [`StoreBreaker`] opens for
//! `RATE_LIMIT_BREAKER_OPEN_DURATION`: no call reaches the store and the local limiter decides
//! every request. When the duration has passed one probe call is let through; its answer closes
//! the breaker and exact counting resumes. Every degraded decision is reported as the metric event
//! `rate_limit_store_degraded`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iam_domain::{
    BootClock, BreakerPermit, LocalRateLimiter, PolicySnapshot, RateCheck, RateDecision,
    RateDecisionRule, RateKey, RateKeyKind, RateKeyParts, RateLimitStore, RatePolicyFields,
    RatePolicyId, ReadyPeers, RequestDigester, RouteId, StoreBreaker, SubjectRef,
};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

pub use self::peers::EndpointReadyPeers;

mod peers;

/// Which of the policies of a route a check decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateStage {
    /// Before authentication: the `ip` and `route` keys.
    Anonymous,
    /// After authentication: the `subject` and `subject_route` keys.
    Authenticated,
}

impl RateStage {
    /// Whether a policy with this key kind belongs to the stage.
    #[must_use]
    pub const fn counts(self, kind: RateKeyKind) -> bool {
        match self {
            Self::Anonymous => matches!(kind, RateKeyKind::Ip | RateKeyKind::Route),
            Self::Authenticated => matches!(kind, RateKeyKind::Subject | RateKeyKind::SubjectRoute),
        }
    }
}

/// What the gate needs of a request to decide its rate policies.
#[derive(Debug, Clone, Copy)]
pub struct RateRequest<'request> {
    /// The snapshot of the request, which holds the rate policies.
    pub snapshot: &'request dyn PolicySnapshot,
    /// The rate policies of the matched route, in the order they apply.
    pub policies: &'request [RatePolicyId],
    /// The route that matched.
    pub route: RouteId,
    /// The client address, when the connection has one.
    pub ip: Option<&'request str>,
    /// The authenticated subject; `None` before authentication.
    pub subject: Option<&'request SubjectRef>,
}

/// The time bounds of the shared store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateStoreBounds {
    /// `RATE_LIMIT_STORE_TIMEOUT`: the longest one call of the store may take.
    pub store_timeout: Duration,
    /// `RATE_LIMIT_BREAKER_OPEN_DURATION`: how long the breaker stays open before one probe.
    pub breaker_open_duration: Duration,
}

/// The ports a [`RateLimitGate`] decides with.
#[derive(Debug, Clone)]
pub struct RateLimitPorts {
    /// The shared counters.
    pub store: Arc<dyn RateLimitStore>,
    /// The in-process limiter: the flood guard and the fallback buckets.
    pub local: Arc<dyn LocalRateLimiter>,
    /// Hashes the key parts.
    pub digester: Arc<dyn RequestDigester>,
    /// Measures the store timeout and the breaker interval.
    pub clock: Arc<dyn BootClock>,
    /// Counts the ready gateway pods for the conservative limit.
    pub peers: Arc<dyn ReadyPeers>,
}

/// Decides the rate policies of a route against the shared counters.
#[derive(Debug)]
pub struct RateLimitGate {
    ports: RateLimitPorts,
    breaker: Mutex<StoreBreaker>,
    /// Whether the breaker is closed without a failure, read without its lock: a healthy store
    /// costs a request no lock (Story 2.4 of #23, FR-11).
    healthy: AtomicBool,
    timeout: Duration,
}

/// A policy of the stage that counts the request: its key and the rules it is decided with.
#[derive(Debug)]
struct Counted<'snapshot> {
    id: RatePolicyId,
    key: RateKey,
    fields: &'snapshot RatePolicyFields,
    rule: RateDecisionRule,
}

impl Counted<'_> {
    const fn check(&self) -> RateCheck<'_> {
        RateCheck {
            policy_id: &self.id,
            key: &self.key,
            rule: &self.rule,
        }
    }
}

/// Why a request was decided by the local limiter, for the degraded metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Degradation {
    Unavailable,
    TimedOut,
    BreakerOpen,
    BreakerOpened,
}

impl Degradation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::TimedOut => "timed_out",
            Self::BreakerOpen => "breaker_open",
            Self::BreakerOpened => "breaker_opened",
        }
    }
}

/// How a call of the shared store ended, for the latency metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreOutcome {
    Answered,
    Unavailable,
    TimedOut,
}

impl StoreOutcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Unavailable => "unavailable",
            Self::TimedOut => "timed_out",
        }
    }
}

impl RateLimitGate {
    /// A gate over `ports`. `bounds.store_timeout` bounds every call of the store and is
    /// measured on the boot clock; the breaker opens for `bounds.breaker_open_duration`.
    #[must_use]
    pub const fn new(ports: RateLimitPorts, bounds: RateStoreBounds) -> Self {
        Self {
            ports,
            breaker: Mutex::new(StoreBreaker::new(bounds.breaker_open_duration)),
            healthy: AtomicBool::new(true),
            timeout: bounds.store_timeout,
        }
    }

    /// The flood guard: one request of `ip` against the in-process per-IP bucket. A request
    /// without an address is admitted.
    #[must_use]
    pub fn check_guard(&self, ip: Option<&str>) -> RateDecision {
        let parts = RateKeyParts {
            ip,
            ..RateKeyParts::default()
        };
        RateKey::new(RateKeyKind::Ip, &parts, self.ports.digester.as_ref())
            .map_or(RateDecision::Admit, |key| {
                self.ports.local.check_guard(&key)
            })
    }

    /// Decides the policies of the route that belong to `stage`, in order, and stops at the first
    /// that rejects; the shared store decides them all in one call. Policies the snapshot does
    /// not hold, and policies whose key needs a part the request lacks, are skipped.
    pub async fn check(&self, stage: RateStage, request: &RateRequest<'_>) -> RateDecision {
        let route = request.route.to_string();
        let subject = request.subject.map(ToString::to_string);
        let parts = RateKeyParts {
            subject: subject.as_deref(),
            ip: request.ip,
            route: Some(route.as_str()),
        };
        let counted: Vec<Counted<'_>> = request
            .policies
            .iter()
            .filter_map(|id| self.counted(stage, request.snapshot, id, &parts))
            .collect();
        if counted.is_empty() {
            return RateDecision::Admit;
        }
        self.decide(&counted).await
    }

    /// The policy `id` when the snapshot holds it, `stage` counts its key and the request carries
    /// the parts of its key.
    fn counted<'snapshot>(
        &self,
        stage: RateStage,
        snapshot: &'snapshot dyn PolicySnapshot,
        id: &RatePolicyId,
        parts: &RateKeyParts<'_>,
    ) -> Option<Counted<'snapshot>> {
        let fields = &snapshot.rate_policy(*id)?.fields;
        if !stage.counts(fields.key_kind()) {
            return None;
        }
        let key = RateKey::new(fields.key_kind(), parts, self.ports.digester.as_ref()).ok()?;
        Some(Counted {
            id: *id,
            key,
            fields,
            rule: RateDecisionRule::for_policy(fields),
        })
    }

    /// The shared store decides every counted policy in one call, under the timeout; the local
    /// limiter decides them when the store cannot.
    async fn decide(&self, counted: &[Counted<'_>]) -> RateDecision {
        let permit = self.permit();
        if permit == BreakerPermit::Skip {
            log_degraded(Degradation::BreakerOpen);
            return self.fallback(counted);
        }
        let checks: Vec<RateCheck<'_>> = counted.iter().map(Counted::check).collect();
        let started = self.ports.clock.now();
        let answer = tokio::time::timeout(self.timeout, self.ports.store.check_all(&checks)).await;
        let elapsed = self.ports.clock.now().saturating_since(started);
        match answer {
            Ok(Ok(decision)) => {
                log_latency(elapsed, StoreOutcome::Answered);
                self.answered(permit);
                decision
            }
            Ok(Err(error)) => {
                log_store_failed(&error, elapsed);
                log_latency(elapsed, StoreOutcome::Unavailable);
                self.failed(permit, Degradation::Unavailable);
                self.fallback(counted)
            }
            Err(late) => {
                log_store_failed(&late, elapsed);
                log_latency(elapsed, StoreOutcome::TimedOut);
                self.failed(permit, Degradation::TimedOut);
                self.fallback(counted)
            }
        }
    }

    fn permit(&self) -> BreakerPermit {
        if self.healthy.load(Ordering::Acquire) {
            return BreakerPermit::Call;
        }
        let now = self.ports.clock.now();
        let mut breaker = self.breaker();
        let permit = breaker.permit(now);
        self.healthy.store(breaker.is_healthy(), Ordering::Release);
        drop(breaker);
        permit
    }

    /// Records an answer of the store. A healthy breaker is closed without a failure, where an
    /// answer changes nothing whatever the permit was, so it is left without taking its lock.
    fn answered(&self, permit: BreakerPermit) {
        if self.healthy.load(Ordering::Acquire) {
            return;
        }
        let mut breaker = self.breaker();
        breaker.record_success(permit);
        self.healthy.store(breaker.is_healthy(), Ordering::Release);
    }

    fn failed(&self, permit: BreakerPermit, reason: Degradation) {
        let now = self.ports.clock.now();
        let mut breaker = self.breaker();
        let opened = breaker.record_failure(permit, now);
        self.healthy.store(breaker.is_healthy(), Ordering::Release);
        drop(breaker);
        log_degraded(reason);
        if opened {
            log_degraded(Degradation::BreakerOpened);
        }
    }

    fn breaker(&self) -> MutexGuard<'_, StoreBreaker> {
        self.breaker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The local fallback buckets under the conservative limits for the ready pods now, in the
    /// order of the policies: the first that rejects ends the decision.
    fn fallback(&self, counted: &[Counted<'_>]) -> RateDecision {
        let ready = self.ports.peers.ready_endpoints();
        for policy in counted {
            let rule = RateDecisionRule::conservative(policy.fields, ready);
            let decision = self
                .ports
                .local
                .check_fallback(&policy.id, &policy.key, &rule);
            if !decision.is_admitted() {
                return decision;
            }
        }
        RateDecision::Admit
    }
}

/// Why the store could not decide. An open breaker asks no store, so it limits these entries.
fn log_store_failed(error: &(dyn std::error::Error + 'static), waited: Duration) {
    let failure = DependencyFailure::caused_by("rate_limit.check", Dependency::Cache, error)
        .or_kind(ErrorKind::Unavailable)
        .after(waited);
    log_failure!(WARN, failure, "the rate limit store could not decide");
}

fn log_degraded(reason: Degradation) {
    let reason = reason.as_str();
    let metric = "rate_limit_store_degraded";
    let message = "the rate limit store is degraded; the local limiter decides";
    tracing::warn!(metric, reason, "{message}");
}

fn log_latency(elapsed: Duration, outcome: StoreOutcome) {
    let seconds = elapsed.as_secs_f64();
    let outcome = outcome.as_str();
    let metric = "rate_limit_store_latency_seconds";
    let message = "latency of a call of the rate limit store";
    tracing::info!(metric, seconds, outcome, "{message}");
}

#[cfg(test)]
mod tests;
