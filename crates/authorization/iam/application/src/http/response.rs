//! The response headers and statuses of the IAM writes (FR-2, FR-75).
//!
//! They are `ETag`, `Location`, `Iam-Policy-Version`, `Iam-Policy-Offset`, `Iam-Propagation-Status`
//! and, for a fenced write, `Iam-Propagation` with its pod counts.

use axum::http::header::{ETAG, LOCATION};
use axum::http::{HeaderName, StatusCode};
use axum::response::AppendHeaders;
use iam_domain::{ChangeReceipt, EntityVersion, PropagationOutcome};

/// The response header that carries the policy version a change produced.
pub const IAM_POLICY_VERSION: HeaderName = HeaderName::from_static("iam-policy-version");

/// The response header that carries the offset at which Kafka stored the `__head` record of the
/// policy version; only a write whose version was acknowledged has it.
pub const IAM_POLICY_OFFSET: HeaderName = HeaderName::from_static("iam-policy-offset");

/// The response header that names the propagation status of a write that was committed and not yet
/// acknowledged by Kafka, next to the status 202.
pub const IAM_PROPAGATION_STATUS: HeaderName = HeaderName::from_static("iam-propagation-status");

/// The response header of a write that waited for Sync-Fence: `complete` when every gateway pod
/// enforces the change, `bounded` when the bound passed with a pod that did not answer.
pub const IAM_PROPAGATION: HeaderName = HeaderName::from_static("iam-propagation");

/// The number of gateway pods that acknowledged a fenced write.
pub const IAM_PROPAGATION_PODS_ACKNOWLEDGED: HeaderName =
    HeaderName::from_static("iam-propagation-pods-acknowledged");

/// The number of gateway pods that did not answer a fenced write in time.
pub const IAM_PROPAGATION_PODS_TIMED_OUT: HeaderName =
    HeaderName::from_static("iam-propagation-pods-timed-out");

/// The headers of a write response, to return with its status and body.
pub type WriteHeaders = AppendHeaders<Vec<(HeaderName, String)>>;

/// The strong `ETag` of an entity version: the number in double quotes, such as `"4"`; the
/// `If-Match` header of a later update or delete returns it.
#[must_use]
pub fn etag(version: EntityVersion) -> String {
    format!("\"{}\"", version.value())
}

/// The headers of an update or a delete.
///
/// They are the `ETag` of the version the change produced and, when the change affected
/// decisions, its `Iam-Policy-Version`. A replay with the same
/// idempotency key returns the same headers, because both come from the stored receipt.
pub fn change_headers(receipt: &ChangeReceipt) -> WriteHeaders {
    let mut headers = vec![(ETAG, etag(receipt.entity_version()))];
    if let Some(version) = receipt.policy_version() {
        headers.push((IAM_POLICY_VERSION, version.value().to_string()));
    }
    headers.extend(propagation_headers(receipt.propagation()));
    AppendHeaders(headers)
}

/// The headers that report what a write learned about the publication of its policy version.
///
/// They are the stored offset of a published one, the status of a committed one that Kafka did
/// not acknowledge, and the fence and its pod counts of a fenced one; none when the write waited
/// for nothing.
#[must_use]
pub fn propagation_headers(outcome: Option<PropagationOutcome>) -> Vec<(HeaderName, String)> {
    match outcome {
        Some(PropagationOutcome::Published { offset }) => {
            vec![(IAM_POLICY_OFFSET, offset.to_string())]
        }
        Some(pending @ PropagationOutcome::CommittedPending) => {
            vec![(IAM_PROPAGATION_STATUS, pending.status().to_owned())]
        }
        Some(PropagationOutcome::Propagated { offset, fence }) => vec![
            (IAM_POLICY_OFFSET, offset.to_string()),
            (IAM_PROPAGATION, fence.status().as_str().to_owned()),
            (
                IAM_PROPAGATION_PODS_ACKNOWLEDGED,
                fence.acknowledged().to_string(),
            ),
            (
                IAM_PROPAGATION_PODS_TIMED_OUT,
                fence.timed_out().to_string(),
            ),
        ],
        None => Vec::new(),
    }
}

/// The status of a write response.
///
/// It is `success` when the write needs no further wait or its version reached Kafka, and
/// `202 Accepted` when the change is committed and its version was not acknowledged within
/// `PUBLISH_WAIT_TIMEOUT`.
#[must_use]
pub const fn write_status(receipt: &ChangeReceipt, success: StatusCode) -> StatusCode {
    match receipt.propagation() {
        Some(PropagationOutcome::CommittedPending) => StatusCode::ACCEPTED,
        Some(PropagationOutcome::Published { .. } | PropagationOutcome::Propagated { .. })
        | None => success,
    }
}

/// The headers of a create.
///
/// They are [`change_headers`] and the `Location` of the created record: the target id of the
/// receipt under `collection` (such as `/api/roles`).
pub fn created_headers(receipt: &ChangeReceipt, collection: &str) -> WriteHeaders {
    let AppendHeaders(mut headers) = change_headers(receipt);
    let location = format!("{collection}/{}", receipt.target().target_id());
    headers.push((LOCATION, location));
    AppendHeaders(headers)
}

#[cfg(test)]
mod tests;
