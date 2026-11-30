//! Port of the long poll that asks one gateway pod for the policy version it enforces (FR-76).

use std::time::Duration;

use crate::sync_fence::GatewayPod;
use crate::value_object::policy_version::PolicyVersion;

/// The question of one long poll: `GET /internal/policy/applied?atLeast=V&offset=O&wait=T`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedRequest {
    /// The version the pod must enforce.
    pub at_least: PolicyVersion,
    /// The offset of the write in the state topic.
    pub offset: i64,
    /// How long the pod may hold the poll.
    pub wait: Duration,
}

/// What a pod answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PodAnswer {
    /// The pod enforces the version; `hard_bound` is the `hardBoundMs` it reported.
    Applied {
        /// The hard bound of the pod, when it reported one.
        hard_bound: Option<Duration>,
    },
    /// The pod did not answer: the wait ended, the pod was busy or unreachable.
    Unanswered {
        /// The hard bound of the pod, when it reported one.
        hard_bound: Option<Duration>,
    },
}

/// Polls the internal listener of a gateway pod.
#[async_trait::async_trait]
pub trait AppliedPoller: std::fmt::Debug + Send + Sync {
    /// One long poll of `pod`; a failure of any kind is [`PodAnswer::Unanswered`].
    async fn poll(&self, pod: &GatewayPod, request: AppliedRequest) -> PodAnswer;
}
