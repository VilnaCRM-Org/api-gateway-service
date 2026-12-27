use iam_domain::ContainerState;
use serde_json::json;

use super::parse_list;

fn list(items: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({ "items": items })).unwrap()
}

#[test]
fn a_pending_pod_without_a_container_status_has_not_started() {
    let body = list(&json!([{
        "metadata": {"name": "pending"},
        "status": {"phase": "Pending"}
    }]));

    let pods = parse_list(&body, 9090).unwrap();

    assert_eq!(pods[0].name(), "pending");
    assert_eq!(pods[0].address(), None);
    assert_eq!(pods[0].gateway(), ContainerState::NotStarted);
}

#[test]
fn a_waiting_gateway_container_has_not_started() {
    let body = list(&json!([{
        "metadata": {"name": "creating"},
        "status": {"phase": "Pending", "podIP": "10.0.0.2", "containerStatuses": [
            {"name": "gateway", "state": {"waiting": {"reason": "ContainerCreating"}}}
        ]}
    }]));

    let pods = parse_list(&body, 9090).unwrap();

    assert_eq!(pods[0].gateway(), ContainerState::NotStarted);
}

#[test]
fn a_terminated_gateway_container_is_terminated() {
    let body = list(&json!([{
        "metadata": {"name": "gone"},
        "status": {"phase": "Running", "podIP": "10.0.0.3", "containerStatuses": [
            {"name": "sidecar", "state": {"running": {}}},
            {"name": "gateway", "state": {"terminated": {"exitCode": 0}}}
        ]}
    }]));

    let pods = parse_list(&body, 9090).unwrap();

    assert_eq!(pods[0].gateway(), ContainerState::Terminated);
}

#[test]
fn a_running_gateway_container_is_polled_at_the_ip_and_port() {
    let body = list(&json!([{
        "metadata": {"name": "running", "deletionTimestamp": "2026-11-28T10:00:00Z"},
        "status": {"phase": "Running", "podIP": "10.0.0.4", "containerStatuses": [
            {"name": "gateway", "state": {"running": {"startedAt": "2026-11-28T09:00:00Z"}}}
        ]}
    }]));

    let pods = parse_list(&body, 9090).unwrap();

    assert_eq!(pods[0].gateway(), ContainerState::Running);
    assert_eq!(pods[0].address(), Some("10.0.0.4"));
    assert_eq!(pods[0].port(), 9090);
}

#[test]
fn a_finished_pod_is_terminated_whatever_its_container_says() {
    let body = list(&json!([{
        "metadata": {"name": "done"},
        "status": {"phase": "Failed", "containerStatuses": [
            {"name": "gateway", "state": {"running": {}}}
        ]}
    }]));

    let pods = parse_list(&body, 9090).unwrap();

    assert_eq!(pods[0].gateway(), ContainerState::Terminated);
}

/// The chart names the container after the workload (`deploy/chart/tests/invariants_test.yaml`).
#[test]
fn the_container_of_the_chart_is_the_gateway() {
    for (state, expected) in [
        (json!({"running": {}}), ContainerState::Running),
        (json!({"terminated": {}}), ContainerState::Terminated),
        (json!({"waiting": {}}), ContainerState::NotStarted),
    ] {
        let body = list(&json!([{
            "metadata": {"name": "iam-gateway-a"},
            "status": {"phase": "Running", "podIP": "10.0.0.5", "containerStatuses": [
                {"name": "iam-gateway", "state": state}
            ]}
        }]));

        let pods = parse_list(&body, 9090).unwrap();

        assert_eq!(pods[0].gateway(), expected);
    }
}

/// Counting such a pod as not started would let a revocation report success without asking it.
#[test]
fn a_running_pod_without_a_known_container_counts_as_running() {
    let body = list(&json!([{
        "metadata": {"name": "renamed"},
        "status": {"phase": "Running", "podIP": "10.0.0.6", "containerStatuses": [
            {"name": "something-else", "state": {"running": {}}}
        ]}
    }]));

    let pods = parse_list(&body, 9090).unwrap();

    assert_eq!(pods[0].gateway(), ContainerState::Running);
}

#[test]
fn null_items_are_an_empty_fleet() {
    assert_eq!(parse_list(br#"{"items": null}"#, 9090).unwrap(), Vec::new());
}

#[test]
fn a_body_that_is_no_pod_list_is_an_error() {
    assert!(parse_list(b"not json", 9090).is_err());
    assert_eq!(parse_list(b"{}", 9090).unwrap(), Vec::new());
}
