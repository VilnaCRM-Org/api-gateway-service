use rstest::rstest;

use super::{ContainerState, FenceOutcome, FencePlan, FenceStatus, GatewayPod};

fn pod(name: &str, state: ContainerState) -> GatewayPod {
    GatewayPod::new(name.to_owned(), Some("10.0.0.1".to_owned()), 9090, state)
}

#[rstest]
#[case(ContainerState::Running, true)]
#[case(ContainerState::NotStarted, false)]
#[case(ContainerState::Terminated, false)]
fn only_a_running_gateway_container_needs_a_poll(
    #[case] state: ContainerState,
    #[case] polled: bool,
) {
    assert_eq!(pod("a", state).needs_poll(), polled);
}

#[test]
fn the_plan_polls_the_running_pod_and_counts_the_others_as_complete() {
    let plan = FencePlan::of(vec![
        pod("pending", ContainerState::NotStarted),
        pod("gone", ContainerState::Terminated),
        pod("running", ContainerState::Running),
    ]);

    assert_eq!(plan.to_poll().len(), 1);
    assert_eq!(
        plan.to_poll().first().map(GatewayPod::name),
        Some("running")
    );
    assert_eq!(plan.complete_without_poll(), 2);
}

#[test]
fn a_pod_exposes_its_listener() {
    let pod = GatewayPod::new("p".to_owned(), None, 9090, ContainerState::Running);

    assert_eq!(pod.address(), None);
    assert_eq!(pod.port(), 9090);
    assert_eq!(pod.gateway(), ContainerState::Running);
}

#[rstest]
#[case(2, 0, FenceStatus::Complete, "complete")]
#[case(1, 1, FenceStatus::Bounded, "bounded")]
#[case(0, 0, FenceStatus::Complete, "complete")]
fn the_verdict_follows_the_pods_that_timed_out(
    #[case] acknowledged: u32,
    #[case] timed_out: u32,
    #[case] status: FenceStatus,
    #[case] word: &str,
) {
    let outcome = FenceOutcome::new(acknowledged, timed_out);

    assert_eq!(outcome.status(), status);
    assert_eq!(outcome.status().as_str(), word);
    assert_eq!(outcome.acknowledged(), acknowledged);
    assert_eq!(outcome.timed_out(), timed_out);
}

#[test]
fn a_pod_with_an_address_is_an_endpoint_of_its_internal_listener() {
    let endpoint = pod("a", ContainerState::Running).endpoint().unwrap();

    assert_eq!(endpoint.address(), "10.0.0.1");
    assert_eq!(endpoint.port(), 9090);
    assert_eq!(endpoint.pod(), Some("a"));
}

#[test]
fn a_pod_without_an_address_is_no_endpoint() {
    let pending = GatewayPod::new("p".to_owned(), None, 9090, ContainerState::NotStarted);

    assert!(pending.endpoint().is_none());
}
