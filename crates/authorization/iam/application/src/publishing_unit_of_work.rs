//! The unit of work that makes a write wait for the Kafka acknowledgement of its policy version
//! (FR-2, FR-75).
//!
//! It commits through the unit of work it wraps and then waits for the relay's stored offset of
//! the `__head` row of the version, for at most the publish wait timeout (`PUBLISH_WAIT_TIMEOUT`).
//! The relay stores that offset at the Kafka acknowledgement with the idempotent relay and only at
//! the completed commit with the transactional relay, so what this waits for is the same in both.
//! The outcome is stored on the change receipt, where a replay with the same idempotency key finds
//! it again.
//!
//! A write in `propagated` mode (the request named it, or the write defaults to it) then waits for
//! Sync-Fence: the gateway pods enforcing the version, or the bound that passed since `t_ack`, the
//! instant the version's `__head` row became visible (FR-76). The mode comes from the request
//! ([`crate::write_mode_request`]); a pod list that cannot be read leaves the write unconfirmed,
//! like a version Kafka did not acknowledge.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    BootClock, ChangeReceipt, IamChange, IamUnitOfWork, PolicyVersion, PropagationOutcome,
    PropagationStore, RepositoryError, WriteMode,
};
use shared_domain::Clock;
use shared_logging::{Dependency, DependencyFailure, log_failure};

use crate::sync_fence_coordinator::SyncFenceCoordinator;

/// How long the wait sleeps between two looks at the stored offset.
pub const PUBLISH_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// The Sync-Fence of a unit of work: the coordinator and the boot clock that `t_ack` is read on.
#[derive(Debug, Clone)]
struct Fence {
    coordinator: Arc<SyncFenceCoordinator>,
    boot_clock: Arc<dyn BootClock>,
}

/// A unit of work that waits for the publication of the version a change produced.
#[derive(Debug)]
pub struct PublishingUnitOfWork {
    inner: Arc<dyn IamUnitOfWork>,
    store: Arc<dyn PropagationStore>,
    clock: Arc<dyn Clock>,
    timeout: Duration,
    fence: Option<Fence>,
}

impl PublishingUnitOfWork {
    /// A unit of work over `inner` that waits at most `timeout` for the acknowledgement.
    #[must_use]
    pub const fn new(
        inner: Arc<dyn IamUnitOfWork>,
        store: Arc<dyn PropagationStore>,
        clock: Arc<dyn Clock>,
        timeout: Duration,
    ) -> Self {
        Self {
            inner,
            store,
            clock,
            timeout,
            fence: None,
        }
    }

    /// The same unit of work with Sync-Fence: a write in `propagated` mode also waits for the
    /// gateway pods, with `t_ack` read on `boot_clock`. Without it `propagated` is served as
    /// `published`.
    #[must_use]
    pub fn with_sync_fence(
        mut self,
        coordinator: Arc<SyncFenceCoordinator>,
        boot_clock: Arc<dyn BootClock>,
    ) -> Self {
        self.fence = Some(Fence {
            coordinator,
            boot_clock,
        });
        self
    }

    async fn commit_and_wait(
        &self,
        change: IamChange,
        write_mode: WriteMode,
    ) -> Result<ChangeReceipt, RepositoryError> {
        let receipt = self.inner.commit(change, write_mode).await?;
        let Some(version) = receipt.policy_version() else {
            return Ok(receipt);
        };
        let outcome = self.wait_for(version).await;
        let outcome = self.fenced(outcome, version, write_mode).await;
        self.remember(&receipt, outcome).await;
        Ok(receipt.with_propagation(outcome))
    }

    /// The outcome after Sync-Fence, when the write is in `propagated` mode and its version was
    /// published; `outcome` itself otherwise.
    async fn fenced(
        &self,
        outcome: PropagationOutcome,
        version: PolicyVersion,
        write_mode: WriteMode,
    ) -> PropagationOutcome {
        let (Some(fence), PropagationOutcome::Published { offset }) = (&self.fence, outcome) else {
            return outcome;
        };
        let mode = crate::write_mode_request::requested().unwrap_or(write_mode);
        if mode != WriteMode::Propagated {
            return outcome;
        }
        let t_ack = fence.boot_clock.now();
        match fence.coordinator.fence(version, offset, t_ack).await {
            Ok(result) => PropagationOutcome::Propagated {
                offset,
                fence: result,
            },
            Err(error) => {
                log_fence_failed(&error);
                PropagationOutcome::CommittedPending
            }
        }
    }

    /// Stores the outcome on the receipt. A write that is committed does not fail because its
    /// outcome could not be stored; a replay then finds none.
    async fn remember(&self, receipt: &ChangeReceipt, outcome: PropagationOutcome) {
        if let Err(error) = self.store.record(receipt.change_id(), outcome).await {
            log_not_stored(&error);
        }
    }

    /// Looks for the stored offset of `version` until it appears or the timeout passes on the
    /// clock.
    async fn wait_for(&self, version: PolicyVersion) -> PropagationOutcome {
        let started = self.clock.now();
        loop {
            if let Some(outcome) = self.settled(version, started).await {
                return outcome;
            }
            tokio::time::sleep(PUBLISH_POLL_INTERVAL).await;
        }
    }

    /// The outcome when the wait is over: the offset was found, the timeout passed, or the store
    /// cannot be read, which leaves the version unconfirmed, the honest answer for a change that
    /// is committed.
    async fn settled(
        &self,
        version: PolicyVersion,
        started: SystemTime,
    ) -> Option<PropagationOutcome> {
        match self.store.published_head_offset(version).await {
            Ok(Some(offset)) => Some(PropagationOutcome::Published { offset }),
            Ok(None) => self
                .expired(started)
                .then_some(PropagationOutcome::CommittedPending),
            Err(error) => {
                log_unreadable(&error);
                Some(PropagationOutcome::CommittedPending)
            }
        }
    }

    /// Whether the timeout passed on the clock since `started`.
    fn expired(&self, started: SystemTime) -> bool {
        self.clock
            .now()
            .duration_since(started)
            .unwrap_or(Duration::ZERO)
            >= self.timeout
    }
}

/// Logs that the gateway pods could not be listed for a fenced write.
fn log_fence_failed(error: &iam_domain::PodListError) {
    let failure =
        DependencyFailure::caused_by("kubernetes.list_pods", Dependency::Kubernetes, error);
    log_failure!(
        WARN,
        failure,
        "the gateway pods could not be listed; the write is not confirmed in force"
    );
}

/// Logs that the outcome of a committed change could not be stored.
fn log_not_stored(error: &RepositoryError) {
    let failure =
        DependencyFailure::caused_by("policy.save_propagation", Dependency::Database, error);
    log_failure!(
        WARN,
        failure,
        "the propagation outcome of a committed change was not stored"
    );
}

/// Logs that the published offset of a policy version could not be read.
fn log_unreadable(error: &RepositoryError) {
    let failure = DependencyFailure::caused_by("policy.read_offset", Dependency::Database, error);
    log_failure!(
        WARN,
        failure,
        "the published offset of a policy version could not be read"
    );
}

#[async_trait::async_trait]
impl IamUnitOfWork for PublishingUnitOfWork {
    async fn commit(
        &self,
        change: IamChange,
        write_mode: WriteMode,
    ) -> Result<ChangeReceipt, RepositoryError> {
        self.commit_and_wait(change, write_mode).await
    }
}

#[cfg(test)]
mod tests;
