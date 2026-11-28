use rstest::rstest;

use super::PropagationOutcome;
use crate::sync_fence::FenceOutcome;

#[rstest]
#[case(PropagationOutcome::Published { offset: 7 })]
#[case(PropagationOutcome::CommittedPending)]
fn an_outcome_round_trips_through_its_stored_columns(#[case] outcome: PropagationOutcome) {
    assert_eq!(
        PropagationOutcome::restore(outcome.status(), outcome.offset()),
        Some(outcome)
    );
}

#[rstest]
#[case("published", None)]
#[case("unknown", Some(3))]
#[case("", None)]
fn unusable_columns_restore_no_outcome(#[case] status: &str, #[case] offset: Option<i64>) {
    assert_eq!(PropagationOutcome::restore(status, offset), None);
}

#[test]
fn only_a_published_outcome_is_published() {
    assert!(PropagationOutcome::Published { offset: 0 }.is_published());
    assert!(!PropagationOutcome::CommittedPending.is_published());
    assert_eq!(PropagationOutcome::CommittedPending.offset(), None);
}

#[rstest]
#[case(PropagationOutcome::Propagated { offset: 7, fence: FenceOutcome::new(2, 0) })]
#[case(PropagationOutcome::Propagated { offset: 7, fence: FenceOutcome::new(1, 1) })]
fn a_fenced_outcome_round_trips_through_its_stored_columns(#[case] outcome: PropagationOutcome) {
    assert!(outcome.is_published());
    assert_eq!(
        PropagationOutcome::restore_with_pods(outcome.status(), outcome.offset(), outcome.pods()),
        Some(outcome)
    );
    assert_eq!(
        PropagationOutcome::restore(outcome.status(), outcome.offset()),
        None
    );
}

#[rstest]
#[case("propagated_complete", Some(1), Some((2, 1)))]
#[case("propagated_bounded", Some(1), Some((2, 0)))]
#[case("propagated_bounded", None, Some((2, 1)))]
#[case("propagated_complete", Some(1), None)]
fn contradictory_fence_columns_restore_no_outcome(
    #[case] status: &str,
    #[case] offset: Option<i64>,
    #[case] pods: Option<(u32, u32)>,
) {
    assert_eq!(
        PropagationOutcome::restore_with_pods(status, offset, pods),
        None
    );
}

#[test]
fn an_unfenced_outcome_has_no_pod_counts() {
    assert_eq!(PropagationOutcome::Published { offset: 1 }.pods(), None);
    assert_eq!(PropagationOutcome::CommittedPending.pods(), None);
}

#[test]
fn only_a_propagated_outcome_reports_how_the_fence_ended() {
    let fence = FenceOutcome::new(1, 1);

    assert_eq!(
        PropagationOutcome::Propagated { offset: 7, fence }.fence(),
        Some(fence)
    );
    assert_eq!(PropagationOutcome::Published { offset: 1 }.fence(), None);
    assert_eq!(PropagationOutcome::CommittedPending.fence(), None);
}
