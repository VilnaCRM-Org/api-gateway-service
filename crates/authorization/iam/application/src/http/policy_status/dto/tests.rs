use std::time::Duration;

use iam_domain::{FenceOutcome, LogEpoch, PolicyVersion, PublishedHead};
use serde_json::json;

use super::{PodStatusResponse, PolicyPropagationResponse, PolicyStatusResponse, millis};
use crate::query::get_policy_status::{PodPolicyState, PolicyStatus};
use crate::query::get_policy_version_propagation::PolicyPropagation;

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

fn status() -> PolicyStatus {
    PolicyStatus {
        committed_version: version(7),
        published: Some(PublishedHead {
            version: version(6),
            offset: 41,
        }),
        log_epoch: LogEpoch::new(3).unwrap(),
        outbox_age: Duration::from_millis(12_500),
        consumer_lag: Duration::from_secs(4),
        pods: vec![
            PodPolicyState {
                name: "gateway-1".to_owned(),
                applied_version: Some(version(6)),
                proof_age: Some(Duration::from_millis(250)),
            },
            PodPolicyState {
                name: "gateway-2".to_owned(),
                applied_version: None,
                proof_age: None,
            },
        ],
    }
}

#[test]
fn the_status_is_shown_with_every_part_of_fr_82() {
    let body = serde_json::to_value(PolicyStatusResponse::from(&status())).unwrap();

    assert_eq!(
        body,
        json!({
            "committedVersion": 7,
            "publishedVersion": 6,
            "publishedOffset": 41,
            "logEpoch": 3,
            "outboxAgeMs": 12_500,
            "userEventsConsumerLagMs": 4_000,
            "pods": [
                {"name": "gateway-1", "appliedVersion": 6, "proofAgeMs": 250},
                {"name": "gateway-2", "appliedVersion": null, "proofAgeMs": null},
            ],
        })
    );
}

#[test]
fn a_status_without_a_published_version_shows_nulls() {
    let mut unpublished = status();
    unpublished.published = None;

    let body = serde_json::to_value(PolicyStatusResponse::from(&unpublished)).unwrap();

    assert_eq!(body["publishedVersion"], json!(null));
    assert_eq!(body["publishedOffset"], json!(null));
}

#[test]
fn a_pod_that_reported_nothing_has_no_version_and_no_age() {
    let pod = PodPolicyState {
        name: "gateway".to_owned(),
        applied_version: None,
        proof_age: None,
    };

    let response = PodStatusResponse::from(&pod);

    assert_eq!(response.applied_version, None);
    assert_eq!(response.proof_age_ms, None);
}

#[test]
fn the_propagation_names_its_status_in_lower_case_with_the_pod_counts() {
    let complete = PolicyPropagation {
        version: version(4),
        outcome: FenceOutcome::new(2, 0),
    };
    let bounded = PolicyPropagation {
        version: version(4),
        outcome: FenceOutcome::new(1, 1),
    };

    assert_eq!(
        serde_json::to_value(PolicyPropagationResponse::from(&complete)).unwrap(),
        json!({"policyVersion": 4, "status": "complete", "podsAcknowledged": 2, "podsTimedOut": 0})
    );
    assert_eq!(
        serde_json::to_value(PolicyPropagationResponse::from(&bounded)).unwrap(),
        json!({"policyVersion": 4, "status": "bounded", "podsAcknowledged": 1, "podsTimedOut": 1})
    );
}

#[test]
fn a_duration_saturates_at_the_largest_number_of_milliseconds() {
    assert_eq!(millis(Duration::from_millis(1_500)), 1_500);
    assert_eq!(millis(Duration::MAX), u64::MAX);
}
