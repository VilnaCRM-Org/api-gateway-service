use std::time::Duration;

use iam_domain::{FenceOutcome, PolicyVersion};
use test_support::log::LogRecorder;

use super::{log_propagated, log_unpublished};
use crate::log_fixtures::entries;

#[test]
fn a_fenced_and_an_unpublished_revocation_are_logged() {
    let (log, _guard) = LogRecorder::install();
    let version = PolicyVersion::new(9).unwrap();

    log_propagated(version, FenceOutcome::new(2, 0), Duration::from_millis(250));
    log_unpublished(version);

    assert_eq!(
        entries(&log),
        [
            "INFO user event revocation propagated metric=revocation_propagation_seconds \
             seconds=0.25 status=complete policy_version=9 pods_acknowledged=2 pods_timed_out=0",
            "WARN the relay did not publish the version of a user event revocation in time; it is \
             not fenced policy_version=9",
        ]
    );
}
