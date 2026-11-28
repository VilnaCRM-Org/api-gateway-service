//! Wire shapes of the policy status and of the propagation wait (FR-82, FR-83).

use std::time::Duration;

use iam_domain::PolicyVersion;
use serde::Serialize;
use utoipa::ToSchema;

use crate::query::get_policy_status::{PodPolicyState, PolicyStatus};
use crate::query::get_policy_version_propagation::PolicyPropagation;

/// What one gateway pod reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = PodPolicyStatus)]
pub struct PodStatusResponse {
    /// The name of the pod.
    #[schema(example = "iam-gateway-7d9f8b6c5-x2x4k")]
    pub name: String,
    /// The policy version the pod enforces; null while it holds no snapshot or did not answer.
    pub applied_version: Option<i64>,
    /// The age of the pod's freshness proof in milliseconds; null while it holds none or the pod
    /// did not answer.
    pub proof_age_ms: Option<u64>,
}

impl From<&PodPolicyState> for PodStatusResponse {
    fn from(pod: &PodPolicyState) -> Self {
        Self {
            name: pod.name.clone(),
            applied_version: pod.applied_version.map(PolicyVersion::value),
            proof_age_ms: pod.proof_age.map(millis),
        }
    }
}

/// How far the policy travelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = PolicyStatus)]
pub struct PolicyStatusResponse {
    /// The policy version of the system of record.
    pub committed_version: i64,
    /// The newest policy version that Kafka acknowledged; null while there is none.
    pub published_version: Option<i64>,
    /// The offset of the published version's `__head` record in the state topic; null while there
    /// is none.
    pub published_offset: Option<i64>,
    /// The epoch of the policy log.
    pub log_epoch: i64,
    /// The age in milliseconds of the oldest outbox row that Kafka did not acknowledge; 0 when
    /// every row is published.
    pub outbox_age_ms: u64,
    /// How far in milliseconds the consumer of the User service events is behind; 0 when it is not
    /// behind.
    pub user_events_consumer_lag_ms: u64,
    /// The gateway pods with the version each enforces and the age of its proof.
    pub pods: Vec<PodStatusResponse>,
}

impl From<&PolicyStatus> for PolicyStatusResponse {
    fn from(status: &PolicyStatus) -> Self {
        Self {
            committed_version: status.committed_version.value(),
            published_version: status.published.map(|head| head.version.value()),
            published_offset: status.published.map(|head| head.offset),
            log_epoch: status.log_epoch.value(),
            outbox_age_ms: millis(status.outbox_age),
            user_events_consumer_lag_ms: millis(status.consumer_lag),
            pods: status.pods.iter().map(PodStatusResponse::from).collect(),
        }
    }
}

/// How far a published policy version travelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = PolicyVersionPropagation)]
pub struct PolicyPropagationResponse {
    /// The policy version that was waited for.
    pub policy_version: i64,
    /// `complete` when every gateway pod enforces the version, `bounded` when the Sync-Fence bound
    /// passed with a pod that did not answer.
    #[schema(example = "complete")]
    pub status: String,
    /// The number of gateway pods that enforce the version.
    pub pods_acknowledged: u32,
    /// The number of gateway pods that did not answer within the bound.
    pub pods_timed_out: u32,
}

impl From<&PolicyPropagation> for PolicyPropagationResponse {
    fn from(propagation: &PolicyPropagation) -> Self {
        Self {
            policy_version: propagation.version.value(),
            status: propagation.outcome.status().as_str().to_owned(),
            pods_acknowledged: propagation.outcome.acknowledged(),
            pods_timed_out: propagation.outcome.timed_out(),
        }
    }
}

/// The milliseconds of `duration`, saturating at the largest number.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests;
