//! The Sync-Fence coordinator of `iam-control` (FR-75, FR-76, `architecture.md` section 9.8).
//!
//! After `t_ack` on the boot clock it lists the gateway pods, counts the pods without a started
//! gateway container and the pods whose gateway container terminated as complete, and long-polls
//! the others on `/internal/policy/applied`. Concurrent writes are batched: a pod has one poll
//! task that always asks for the highest pending version. The fence returns `complete` when every
//! polled pod answered, or `bounded` at `t_ack` plus the larger of the own `FRESHNESS_HARD_BOUND`
//! and the highest `hardBoundMs` any pod reported in the last 24 hours, plus `SYNC_FENCE_MARGIN`,
//! so that a fleet in the middle of a `T_hard` change never gets an early `bounded`.

mod ledger;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iam_domain::{
    AppliedPoller, AppliedRequest, BootClock, BootInstant, FenceOutcome, FencePlan, GatewayPod,
    PodAnswer, PodListError, PodLister, PolicyVersion,
};
use tokio::sync::watch;
use tokio::time::Instant;

use ledger::Ledger;

/// How long a pod's poll task waits for further writes before it asks, so that writes that arrive
/// together share one long poll.
pub const BATCH_WINDOW: Duration = Duration::from_millis(5);

/// How long a poll task waits after a poll that went unanswered before it asks again.
pub const RETRY_DELAY: Duration = Duration::from_millis(100);

/// How much longer than the wait it asked for the coordinator holds a poll before it counts the
/// pod as not answering.
const POLL_GRACE: Duration = Duration::from_secs(2);

/// How long a reported `hardBoundMs` counts (24 hours).
const BOUND_MEMORY: Duration = Duration::from_hours(24);

/// The configured values of the coordinator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncFenceSettings {
    /// `FRESHNESS_HARD_BOUND` of `iam-control`.
    pub hard_bound: Duration,
    /// `SYNC_FENCE_MARGIN`.
    pub margin: Duration,
}

/// The ports of the coordinator.
#[derive(Debug, Clone)]
pub struct SyncFencePorts {
    /// Lists the gateway pods.
    pub pods: Arc<dyn PodLister>,
    /// Long-polls one pod.
    pub poller: Arc<dyn AppliedPoller>,
    /// The boot clock that `t_ack` and the bound are counted on.
    pub clock: Arc<dyn BootClock>,
}

/// Waits for the gateway pods to enforce a policy version.
#[derive(Debug)]
pub struct SyncFenceCoordinator {
    ports: SyncFencePorts,
    settings: SyncFenceSettings,
    reported: Mutex<HashMap<Duration, BootInstant>>,
    ledgers: Mutex<HashMap<String, Arc<Ledger>>>,
}

impl SyncFenceCoordinator {
    /// A coordinator over `ports`.
    #[must_use]
    pub fn new(ports: SyncFencePorts, settings: SyncFenceSettings) -> Self {
        Self {
            ports,
            settings,
            reported: Mutex::new(HashMap::new()),
            ledgers: Mutex::new(HashMap::new()),
        }
    }

    /// The pod list the coordinator counts the fleet with, for the readers that list the same
    /// pods.
    #[must_use]
    pub fn pods(&self) -> Arc<dyn PodLister> {
        Arc::clone(&self.ports.pods)
    }

    /// Waits until every gateway pod enforces `version` or the bound passed since `t_ack`.
    ///
    /// `offset` is the offset of the version's `__head` record, which a bootstrapping pod compares
    /// with the end of the state topic it captured.
    ///
    /// # Errors
    ///
    /// [`PodListError`] when the pods cannot be listed: the fleet cannot be counted, so the write
    /// is not confirmed in force.
    pub async fn fence(
        self: &Arc<Self>,
        version: PolicyVersion,
        offset: i64,
        t_ack: BootInstant,
    ) -> Result<FenceOutcome, PodListError> {
        let plan = FencePlan::of(self.ports.pods.list().await?);
        let until = self.deadline(t_ack);
        let receivers: Vec<_> = plan
            .to_poll()
            .iter()
            .map(|pod| self.ask(pod, version, offset, until))
            .collect();
        let remaining = until.saturating_since(self.ports.clock.now());
        let expiry = Instant::now()
            .checked_add(remaining)
            .unwrap_or_else(Instant::now);
        let answered = answered(receivers, version, expiry).await;
        let polled = u32::try_from(plan.to_poll().len()).unwrap_or(u32::MAX);
        let outcome = FenceOutcome::new(
            plan.complete_without_poll().saturating_add(answered),
            polled.saturating_sub(answered),
        );
        record(outcome);
        Ok(outcome)
    }

    /// `t_ack` plus the larger of the own bound and the highest bound reported in the last 24
    /// hours, plus the margin.
    fn deadline(&self, t_ack: BootInstant) -> BootInstant {
        let bound = self.highest_bound().max(self.settings.hard_bound);
        t_ack
            .checked_add(bound.saturating_add(self.settings.margin))
            .unwrap_or(t_ack)
    }

    /// The highest `hardBoundMs` a pod reported within the memory; zero when none did.
    fn highest_bound(&self) -> Duration {
        let now = self.ports.clock.now();
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        reported.retain(|_bound, at| now.saturating_since(*at) <= BOUND_MEMORY);
        reported.keys().copied().max().unwrap_or(Duration::ZERO)
    }

    /// Remembers the bound a pod reported.
    fn learn(&self, answer: PodAnswer) {
        let (PodAnswer::Applied { hard_bound } | PodAnswer::Unanswered { hard_bound }) = answer;
        if let Some(bound) = hard_bound {
            let now = self.ports.clock.now();
            self.reported
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(bound, now);
        }
    }

    /// Registers the question for `pod` and starts its poll task when none runs.
    fn ask(
        self: &Arc<Self>,
        pod: &GatewayPod,
        version: PolicyVersion,
        offset: i64,
        until: BootInstant,
    ) -> watch::Receiver<i64> {
        let ledger = self.ledger_of(pod.name());
        let receiver = ledger.subscribe();
        if ledger.request(version, offset, until) {
            tokio::spawn(Arc::clone(self).poll_pod(pod.clone(), ledger));
        }
        receiver
    }

    fn ledger_of(&self, name: &str) -> Arc<Ledger> {
        let mut ledgers = self.ledgers.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(
            ledgers
                .entry(name.to_owned())
                .or_insert_with(|| Arc::new(Ledger::new())),
        )
    }

    /// The poll task of one pod: asks for the highest pending version until the pod answered it
    /// or no write waits for it any longer.
    async fn poll_pod(self: Arc<Self>, pod: GatewayPod, ledger: Arc<Ledger>) {
        tokio::time::sleep(BATCH_WINDOW).await;
        while let Some(ask) = ledger.next(self.ports.clock.now()) {
            let wait = ask.until.saturating_since(self.ports.clock.now());
            let request = AppliedRequest {
                at_least: ask.version,
                offset: ask.offset,
                wait,
            };
            let answer = tokio::time::timeout(
                wait.saturating_add(POLL_GRACE),
                self.ports.poller.poll(&pod, request),
            )
            .await
            .unwrap_or(PodAnswer::Unanswered { hard_bound: None });
            self.learn(answer);
            match answer {
                PodAnswer::Applied { .. } => ledger.acknowledge(ask.version),
                PodAnswer::Unanswered { .. } => tokio::time::sleep(RETRY_DELAY).await,
            }
        }
    }
}

/// Emits the metric event `sync_fence_outcomes_total`, by status.
fn record(outcome: FenceOutcome) {
    let status = outcome.status().as_str();
    let (pods_acknowledged, pods_timed_out) = (outcome.acknowledged(), outcome.timed_out());
    tracing::info!(
        metric = "sync_fence_outcomes_total",
        status,
        pods_acknowledged,
        pods_timed_out,
        "sync-fence outcome"
    );
}

/// How many of the pods behind `receivers` acknowledged `version` before `expiry`.
async fn answered(
    receivers: Vec<watch::Receiver<i64>>,
    version: PolicyVersion,
    expiry: Instant,
) -> u32 {
    let mut answered = 0_u32;
    for mut receiver in receivers {
        let reached = tokio::time::timeout_at(
            expiry,
            receiver.wait_for(|acknowledged| *acknowledged >= version.value()),
        )
        .await;
        if matches!(reached, Ok(Ok(_))) {
            answered = answered.saturating_add(1);
        }
    }
    answered
}

#[cfg(test)]
mod tests;
