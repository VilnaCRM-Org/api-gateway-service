//! Waits for a published policy version to reach the gateway pods (FR-83).
//!
//! It waits as the `SyncFenceCoordinator` does for a write in `propagated` mode, with `t_ack` read
//! on the boot clock when the request arrives. A version whose `__head` row Kafka did not
//! acknowledge has nothing to wait for and is a violation of `version` (422).

use std::sync::Arc;

use iam_domain::{
    BootClock, FenceOutcome, InvalidIamValue, PodListError, PolicyVersion, PropagationStore,
};
use shared_domain::{Query, QueryHandler};
use shared_logging::{Dependency, DependencyFailure, log_failure};

use crate::error::IamError;
use crate::sync_fence_coordinator::SyncFenceCoordinator;

/// Asks the pods to confirm `version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GetPolicyVersionPropagationQuery {
    /// The policy version, as the client wrote it.
    pub version: i64,
}

/// How far a published version travelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyPropagation {
    /// The policy version that was waited for.
    pub version: PolicyVersion,
    /// The outcome of the wait: `complete` or `bounded` with the pod counts.
    pub outcome: FenceOutcome,
}

impl Query for GetPolicyVersionPropagationQuery {
    type Output = PolicyPropagation;
    type Error = IamError;
    const NAME: &'static str = "GetPolicyVersionPropagationQuery";
}

/// Handles [`GetPolicyVersionPropagationQuery`].
#[derive(Debug)]
pub struct GetPolicyVersionPropagationQueryHandler {
    store: Arc<dyn PropagationStore>,
    coordinator: Arc<SyncFenceCoordinator>,
    boot_clock: Arc<dyn BootClock>,
}

impl GetPolicyVersionPropagationQueryHandler {
    /// A handler that finds the published offset in `store` and waits through `coordinator`, with
    /// `t_ack` read on `boot_clock`.
    #[must_use]
    pub const fn new(
        store: Arc<dyn PropagationStore>,
        coordinator: Arc<SyncFenceCoordinator>,
        boot_clock: Arc<dyn BootClock>,
    ) -> Self {
        Self {
            store,
            coordinator,
            boot_clock,
        }
    }

    async fn wait(&self, requested: i64) -> Result<PolicyPropagation, IamError> {
        let version = PolicyVersion::new(requested).map_err(negative)?;
        let offset = self
            .store
            .published_head_offset(version)
            .await?
            .ok_or_else(not_published)?;
        let t_ack = self.boot_clock.now();
        let outcome = self
            .coordinator
            .fence(version, offset, t_ack)
            .await
            .map_err(|error| unreadable_pods(&error))?;
        Ok(PolicyPropagation { version, outcome })
    }
}

fn negative(_error: InvalidIamValue) -> IamError {
    IamError::invalid_property(
        "version",
        "The policy version must be 0 or greater.",
        "policy_version",
    )
}

fn not_published() -> IamError {
    IamError::invalid_property(
        "version",
        "The policy version is not published yet.",
        "not_published",
    )
}

fn unreadable_pods(error: &PodListError) -> IamError {
    let failure =
        DependencyFailure::caused_by("kubernetes.list_pods", Dependency::Kubernetes, error);
    log_failure!(
        WARN,
        failure,
        "the gateway pods cannot be listed for the propagation wait"
    );
    IamError::PropagationUnavailable
}

#[async_trait::async_trait]
impl QueryHandler<GetPolicyVersionPropagationQuery> for GetPolicyVersionPropagationQueryHandler {
    async fn handle(
        &self,
        query: GetPolicyVersionPropagationQuery,
    ) -> Result<PolicyPropagation, IamError> {
        self.wait(query.version).await
    }
}

#[cfg(test)]
mod tests;
