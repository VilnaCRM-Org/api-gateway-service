//! The asynchronous fence of the revocations that the consumer applied: it waits for the relay to
//! publish the policy version, hands the version to the Sync-Fence coordinator and records
//! `revocation_propagation_seconds` when the fence ends.

use std::sync::Arc;
use std::time::Duration;

use iam_domain::{FenceOutcome, PolicyVersion, PropagationStore};
use shared_logging::{Dependency, DependencyFailure, log_failure};
use tokio::time::Instant;

use super::RevocationFence;

/// How long the wait for the published offset sleeps between two looks at the store.
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Starts one fence task per batch.
#[derive(Debug, Clone)]
pub(super) struct Propagation {
    fence: RevocationFence,
    store: Arc<dyn PropagationStore>,
    wait: Duration,
}

impl Propagation {
    pub(super) fn new(
        fence: RevocationFence,
        store: Arc<dyn PropagationStore>,
        wait: Duration,
    ) -> Self {
        Self { fence, store, wait }
    }

    /// Fences `version` in a task of its own; the caller never waits for it.
    pub(super) fn spawn(&self, version: PolicyVersion) {
        let this = self.clone();
        drop(tokio::spawn(async move { this.run(version).await }));
    }

    async fn run(&self, version: PolicyVersion) {
        let started = self.fence.boot_clock.now();
        let Some(offset) = self.published_offset(version).await else {
            log_unpublished(version);
            return;
        };
        let t_ack = self.fence.boot_clock.now();
        match self.fence.coordinator.fence(version, offset, t_ack).await {
            Ok(outcome) => {
                let elapsed = self.fence.boot_clock.now().saturating_since(started);
                log_propagated(version, outcome, elapsed);
            }
            Err(error) => log_fence_failed(&error),
        }
    }

    /// The offset of the `__head` row of `version`, once the relay published it; none when it did
    /// not within the wait.
    async fn published_offset(&self, version: PolicyVersion) -> Option<i64> {
        let deadline = Instant::now().checked_add(self.wait)?;
        loop {
            match self.store.published_head_offset(version).await {
                Ok(Some(offset)) => return Some(offset),
                Ok(None) => {}
                Err(error) => log_unreadable(&error),
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}

/// Emits the metric event `revocation_propagation_seconds`: the time from the consumer's commit to
/// the end of the fence of the version, by status.
fn log_propagated(version: PolicyVersion, outcome: FenceOutcome, elapsed: Duration) {
    let seconds = elapsed.as_secs_f64();
    let status = outcome.status().as_str();
    let policy_version = version.value();
    let pods_acknowledged = outcome.acknowledged();
    let pods_timed_out = outcome.timed_out();
    let metric = "revocation_propagation_seconds";
    let message = "user event revocation propagated";
    tracing::info!(
        message,
        metric,
        seconds,
        status,
        policy_version,
        pods_acknowledged,
        pods_timed_out,
    );
}

fn log_unpublished(version: PolicyVersion) {
    let policy_version = version.value();
    let message = "the relay did not publish the version of a user event revocation in time; it is not fenced";
    tracing::warn!(policy_version, "{message}");
}

fn log_unreadable(error: &iam_domain::RepositoryError) {
    let failure = DependencyFailure::caused_by("policy.read_offset", Dependency::Database, error);
    log_failure!(
        WARN,
        failure,
        "the published offset of a policy version could not be read"
    );
}

fn log_fence_failed(error: &iam_domain::PodListError) {
    let failure =
        DependencyFailure::caused_by("kubernetes.list_pods", Dependency::Kubernetes, error);
    log_failure!(
        WARN,
        failure,
        "the gateway pods could not be listed for a user event revocation"
    );
}

#[cfg(test)]
mod tests;
