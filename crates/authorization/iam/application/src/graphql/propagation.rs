//! GraphQL side of the write outcome: the `consistency` input of every write and the
//! `propagation` field of its payload (FR-75).
//!
//! The values are the upper-case words `PUBLISHED`, `PROPAGATED` and `COMMITTED_PENDING`, carried
//! as text like the other closed value sets of this schema (`kind`, `status`).

use async_graphql::SimpleObject;
use iam_domain::{ChangeReceipt, FenceStatus, PolicyVersion, PropagationOutcome, WriteMode};
use shared_application::http::Problem;

use crate::error::IamError;

/// The `status` of a write whose policy version Kafka acknowledged.
pub const STATUS_PUBLISHED: &str = "PUBLISHED";

/// The `status` of a committed write whose policy version Kafka did not acknowledge in time.
pub const STATUS_COMMITTED_PENDING: &str = "COMMITTED_PENDING";

/// The `status` of a write that every gateway pod enforces.
pub const STATUS_COMPLETE: &str = "COMPLETE";

/// The `status` of a write whose Sync-Fence bound passed with a pod that did not answer.
pub const STATUS_BOUNDED: &str = "BOUNDED";

/// What a write learned about the publication of its policy version.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "Propagation")]
pub struct PropagationObject {
    /// How far the change got: `PUBLISHED` when Kafka acknowledged the policy version, `COMPLETE` when every gateway pod then enforced it, `BOUNDED` when the Sync-Fence bound passed with a pod that did not answer, or `COMMITTED_PENDING` when the change is committed and Kafka did not acknowledge the version within the wait.
    pub status: String,
    /// The policy version that the change produced.
    pub policy_version: Option<i64>,
    /// The number of gateway pods that enforce the version, null unless the write was fenced (`COMPLETE` or `BOUNDED`).
    pub pods_acknowledged: Option<i32>,
    /// The number of gateway pods that did not answer within the Sync-Fence bound, null unless the write was fenced (`COMPLETE` or `BOUNDED`).
    pub pods_timed_out: Option<i32>,
}

/// Maps the receipt of a write to the GraphQL propagation field, as `response::write_status` maps
/// it to a REST status.
#[derive(Debug, Clone, Copy)]
pub struct WriteOutcomeMapper;

impl WriteOutcomeMapper {
    /// The propagation of a receipt, none when the change did not affect decisions and waited for
    /// nothing.
    #[must_use]
    pub fn propagation(receipt: &ChangeReceipt) -> Option<PropagationObject> {
        Self::of(
            receipt.propagation(),
            receipt.policy_version().map(PolicyVersion::value),
        )
    }

    /// The propagation of an outcome that a write learned, with the policy version it produced;
    /// none when the write waited for nothing.
    #[must_use]
    pub fn of(
        outcome: Option<PropagationOutcome>,
        policy_version: Option<i64>,
    ) -> Option<PropagationObject> {
        let outcome = outcome?;
        let status = match outcome {
            PropagationOutcome::Published { .. } => STATUS_PUBLISHED,
            PropagationOutcome::CommittedPending => STATUS_COMMITTED_PENDING,
            PropagationOutcome::Propagated { fence, .. } => match fence.status() {
                FenceStatus::Complete => STATUS_COMPLETE,
                FenceStatus::Bounded => STATUS_BOUNDED,
            },
        };
        let pods = outcome.pods();
        Some(PropagationObject {
            status: status.to_owned(),
            policy_version,
            pods_acknowledged: pods.map(|(acknowledged, _timed_out)| count(acknowledged)),
            pods_timed_out: pods.map(|(_acknowledged, timed_out)| count(timed_out)),
        })
    }
}

/// A pod count as the GraphQL `Int`.
fn count(pods: u32) -> i32 {
    i32::try_from(pods).unwrap_or(i32::MAX)
}

/// The write mode that the `consistency` input names, `published` when it is absent.
///
/// # Errors
///
/// The 422 problem of a value that is neither `PUBLISHED` nor `PROPAGATED`.
pub fn write_mode(consistency: Option<&str>) -> Result<WriteMode, Problem> {
    Ok(requested_write_mode(consistency)?.unwrap_or_default())
}

/// The write mode that the `consistency` input names, none when it is absent, for a write that
/// has a default mode of its own (FR-23).
///
/// # Errors
///
/// The 422 problem of a value that is neither `PUBLISHED` nor `PROPAGATED`.
pub fn requested_write_mode(consistency: Option<&str>) -> Result<Option<WriteMode>, Problem> {
    let mode = parse_consistency(consistency)?;
    crate::write_mode_request::record(mode);
    Ok(mode)
}

fn parse_consistency(consistency: Option<&str>) -> Result<Option<WriteMode>, Problem> {
    match consistency {
        None => Ok(None),
        Some("PUBLISHED") => Ok(Some(WriteMode::Published)),
        Some("PROPAGATED") => Ok(Some(WriteMode::Propagated)),
        Some(_other) => Err(Problem::from(IamError::invalid_property(
            "consistency",
            "The consistency must be `PUBLISHED` or `PROPAGATED`.",
            "write_mode",
        ))),
    }
}

#[cfg(test)]
mod tests;
