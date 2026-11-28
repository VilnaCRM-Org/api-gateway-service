//! GraphQL objects and the resolvers of the policy status and the propagation wait (FR-82,
//! FR-83).
//!
//! The resolvers share the use-case calls of the REST handlers, so both transports apply one set of
//! rules.

use async_graphql::{Context, SimpleObject};
use iam_domain::FenceStatus;
use shared_application::http::Problem;

use super::propagation::{STATUS_BOUNDED, STATUS_COMPLETE};
use super::{require_caller, state};
use crate::http::policy_status::dto::{PodStatusResponse, PolicyStatusResponse};
use crate::http::policy_status::{read_policy_status, wait_for_policy_version};
use crate::query::get_policy_version_propagation::PolicyPropagation;

/// What one gateway pod reported.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "PodPolicyStatus")]
pub struct PodPolicyStatusObject {
    /// The name of the pod.
    pub name: String,
    /// The policy version the pod enforces; null while it holds no snapshot or did not answer.
    pub applied_version: Option<i64>,
    /// The age of the pod's freshness proof in milliseconds; null while it holds none or the pod did not answer.
    pub proof_age_ms: Option<i64>,
}

impl From<PodStatusResponse> for PodPolicyStatusObject {
    fn from(pod: PodStatusResponse) -> Self {
        Self {
            name: pod.name,
            applied_version: pod.applied_version,
            proof_age_ms: pod.proof_age_ms.map(int),
        }
    }
}

/// How far the policy travelled.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "PolicyStatus")]
pub struct PolicyStatusObject {
    /// The policy version of the system of record.
    pub committed_version: i64,
    /// The newest policy version that Kafka acknowledged; null while there is none.
    pub published_version: Option<i64>,
    /// The offset of the published version's `__head` record in the state topic; null while there is none.
    pub published_offset: Option<i64>,
    /// The epoch of the policy log.
    pub log_epoch: i64,
    /// The age in milliseconds of the oldest outbox row that Kafka did not acknowledge; 0 when every row is published.
    pub outbox_age_ms: i64,
    /// How far in milliseconds the consumer of the User service events is behind; 0 when it is not behind.
    pub user_events_consumer_lag_ms: i64,
    /// The gateway pods with the version each enforces and the age of its proof.
    pub pods: Vec<PodPolicyStatusObject>,
}

impl From<PolicyStatusResponse> for PolicyStatusObject {
    fn from(status: PolicyStatusResponse) -> Self {
        Self {
            committed_version: status.committed_version,
            published_version: status.published_version,
            published_offset: status.published_offset,
            log_epoch: status.log_epoch,
            outbox_age_ms: int(status.outbox_age_ms),
            user_events_consumer_lag_ms: int(status.user_events_consumer_lag_ms),
            pods: status
                .pods
                .into_iter()
                .map(PodPolicyStatusObject::from)
                .collect(),
        }
    }
}

/// How far a published policy version travelled.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "PolicyVersionPropagation")]
pub struct PolicyVersionPropagationObject {
    /// The policy version that was waited for.
    pub policy_version: i64,
    /// `COMPLETE` when every gateway pod enforces the version, `BOUNDED` when the Sync-Fence bound passed with a pod that did not answer.
    pub status: String,
    /// The number of gateway pods that enforce the version.
    pub pods_acknowledged: i32,
    /// The number of gateway pods that did not answer within the bound.
    pub pods_timed_out: i32,
}

impl From<&PolicyPropagation> for PolicyVersionPropagationObject {
    fn from(propagation: &PolicyPropagation) -> Self {
        let status = match propagation.outcome.status() {
            FenceStatus::Complete => STATUS_COMPLETE,
            FenceStatus::Bounded => STATUS_BOUNDED,
        };
        Self {
            policy_version: propagation.version.value(),
            status: status.to_owned(),
            pods_acknowledged: count(propagation.outcome.acknowledged()),
            pods_timed_out: count(propagation.outcome.timed_out()),
        }
    }
}

/// A number of milliseconds as the GraphQL `Int`.
fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// A pod count as the GraphQL `Int`.
fn count(pods: u32) -> i32 {
    i32::try_from(pods).unwrap_or(i32::MAX)
}

/// Reads the policy status as the caller of the request.
pub(super) async fn policy_status_field(ctx: &Context<'_>) -> Result<PolicyStatusObject, Problem> {
    require_caller(ctx)?;
    let status = read_policy_status(state(ctx)?).await?;
    Ok(PolicyStatusObject::from(PolicyStatusResponse::from(
        &status,
    )))
}

/// Waits for a published policy version as the caller of the request.
pub(super) async fn policy_version_propagation_field(
    ctx: &Context<'_>,
    policy_version: i64,
) -> Result<PolicyVersionPropagationObject, Problem> {
    require_caller(ctx)?;
    let propagation = wait_for_policy_version(state(ctx)?, policy_version).await?;
    Ok(PolicyVersionPropagationObject::from(&propagation))
}
