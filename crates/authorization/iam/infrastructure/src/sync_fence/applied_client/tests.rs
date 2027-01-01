use std::time::Duration;

use iam_domain::{AppliedRequest, ContainerState, GatewayPod, PodAnswer, PolicyVersion};
use test_support::log::LogRecorder;

use super::{HyperAppliedPoller, applied_uri, parse};
use crate::http_stub::{answering, response};

fn request() -> AppliedRequest {
    AppliedRequest {
        at_least: PolicyVersion::new(7).unwrap(),
        offset: 41,
        wait: Duration::from_millis(15_500),
    }
}

fn pod(address: Option<&str>) -> GatewayPod {
    GatewayPod::new(
        "gw".to_owned(),
        address.map(str::to_owned),
        9090,
        ContainerState::Running,
    )
}

#[test]
fn the_poll_carries_the_version_the_offset_and_the_wait() {
    let uri = applied_uri(&pod(Some("10.0.1.7")), request()).unwrap();

    assert_eq!(
        uri.to_string(),
        "http://10.0.1.7:9090/internal/policy/applied?atLeast=7&offset=41&wait=15500"
    );
}

#[test]
fn an_ipv6_address_is_put_in_brackets() {
    let uri = applied_uri(&pod(Some("fd00::7")), request()).unwrap();

    assert!(uri.to_string().starts_with("http://[fd00::7]:9090/"));
}

#[test]
fn a_pod_without_a_usable_address_has_no_uri() {
    assert!(applied_uri(&pod(None), request()).is_none());
    assert!(applied_uri(&pod(Some("not a host")), request()).is_none());
}

#[test]
fn an_applied_answer_carries_the_hard_bound_of_the_pod() {
    let answer = parse(br#"{"version":7,"pod":"gw","hardBoundMs":15000}"#);

    assert_eq!(
        answer,
        PodAnswer::Applied {
            hard_bound: Some(Duration::from_secs(15))
        }
    );
}

#[test]
fn a_body_without_a_bound_is_still_applied() {
    assert_eq!(
        parse(br#"{"version":null}"#),
        PodAnswer::Applied { hard_bound: None }
    );
}

#[test]
fn a_body_that_is_not_a_report_proves_nothing() {
    assert_eq!(
        parse(b"<html></html>"),
        PodAnswer::Unanswered { hard_bound: None }
    );
}

#[tokio::test]
async fn a_pod_that_cannot_be_reached_is_logged_and_unanswered() {
    let (log, _guard) = LogRecorder::install();
    let poller = HyperAppliedPoller::default();
    let unreachable = GatewayPod::new(
        "gw".to_owned(),
        Some("127.0.0.1".to_owned()),
        1,
        ContainerState::Running,
    );

    let answer = iam_domain::AppliedPoller::poll(&poller, &unreachable, request()).await;

    assert_eq!(answer, PodAnswer::Unanswered { hard_bound: None });
    let failure = log.only_failure();
    assert!(
        failure.starts_with(
            "WARN a gateway pod did not say which policy it applied operation=policy.ask_applied \
             dependency=upstream error.kind=connection_refused error=client error (Connect)"
        ),
        "{failure}"
    );
    assert!(format!("{poller:?}").starts_with("HyperAppliedPoller"));
}

async fn polled_answer(reply: Vec<u8>) -> (PodAnswer, Vec<String>) {
    let stub = answering(reply).await;
    let pod = GatewayPod::new(
        "gw".to_owned(),
        Some("127.0.0.1".to_owned()),
        stub.port,
        ContainerState::Running,
    );

    let answer = iam_domain::AppliedPoller::poll(&HyperAppliedPoller::new(), &pod, request()).await;

    (answer, stub.heads())
}

#[tokio::test]
async fn a_pod_that_reports_its_bound_is_applied() {
    let (answer, heads) = polled_answer(response(
        "200 OK",
        r#"{"version":7,"pod":"gw","hardBoundMs":15000}"#,
    ))
    .await;

    assert_eq!(
        answer,
        PodAnswer::Applied {
            hard_bound: Some(Duration::from_secs(15))
        }
    );
    assert!(heads[0].starts_with("GET /internal/policy/applied?atLeast=7&offset=41&wait=15500 "));
}

#[tokio::test]
async fn a_pod_that_answers_after_the_wait_without_the_version_is_unanswered() {
    let (answer, _heads) = polled_answer(response("204 No Content", "")).await;

    assert_eq!(answer, PodAnswer::Unanswered { hard_bound: None });
}

#[tokio::test]
async fn an_answer_longer_than_the_report_is_logged_and_unanswered() {
    let (log, _guard) = LogRecorder::install();
    let (answer, _heads) = polled_answer(response("200 OK", &"x".repeat(5000))).await;

    assert_eq!(answer, PodAnswer::Unanswered { hard_bound: None });
    assert_eq!(
        log.failures(),
        [
            "WARN a gateway pod did not say which policy it applied operation=policy.ask_applied \
             dependency=upstream error.kind=unavailable error=length limit exceeded"
        ]
    );
}

#[tokio::test]
async fn a_pod_without_an_address_is_unanswered() {
    let silent = pod(None);

    let answer =
        iam_domain::AppliedPoller::poll(&HyperAppliedPoller::new(), &silent, request()).await;

    assert_eq!(answer, PodAnswer::Unanswered { hard_bound: None });
}
