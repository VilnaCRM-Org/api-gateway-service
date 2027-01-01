use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use iam_application::ReadinessGate;
use rstest::rstest;
use test_support::log::LogRecorder;
use tokio::sync::watch;
use tokio::time::Instant;
use tower::ServiceExt as _;

use super::{Drain, RETIRE_SPREAD, is_loopback, retire_spread, with_drain};

const DELAY: Duration = Duration::from_secs(45);

struct Pod {
    gate: Arc<ReadinessGate>,
    stop: watch::Sender<bool>,
    router: Router,
}

fn pod() -> Pod {
    let gate = Arc::new(ReadinessGate::new());
    let (stop, stopping) = watch::channel(false);
    let drain = Drain::new(Arc::clone(&gate), DELAY, stopping);
    Pod {
        gate,
        stop,
        router: with_drain(Router::new(), drain),
    }
}

fn request(peer: &str) -> Request<Body> {
    let mut request = Request::get("/internal/drain").body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    request
}

#[rstest]
#[case("127.0.0.1:5000", true)]
#[case("127.0.0.2:5000", false)]
#[case("[::1]:5000", true)]
#[case("[::ffff:127.0.0.1]:5000", true)]
#[case("[::2]:5000", false)]
#[case("10.0.3.7:5000", false)]
#[case("[2001:db8::7]:5000", false)]
fn only_the_loopback_addresses_are_loopback(#[case] peer: &str, #[case] expected: bool) {
    assert_eq!(is_loopback(peer.parse().unwrap()), expected);
}

#[tokio::test(start_paused = true)]
async fn a_loopback_peer_drains_the_pod_and_gets_the_answer_after_the_delay() {
    let pod = pod();
    let shedding = pod.gate.shedding();
    let start = Instant::now();
    let (log, _guard) = LogRecorder::install();

    let response = pod.router.oneshot(request("127.0.0.1:4000")).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(Instant::now().duration_since(start), DELAY);
    assert!(pod.gate.is_draining());
    assert!(!pod.gate.is_ready());
    assert!(*shedding.borrow());
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"drained");
    assert_eq!(
        log.entries(),
        [
            "INFO draining: readiness off, connections told to leave delay_ms=45000",
            "INFO drain delay over"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_pod_is_not_ready_at_once_while_the_call_still_waits() {
    let pod = pod();
    let gate = Arc::clone(&pod.gate);
    let call = tokio::spawn(pod.router.oneshot(request("[::1]:4000")));

    tokio::time::sleep(Duration::from_millis(1)).await;

    assert!(!gate.is_ready());
    assert!(!call.is_finished());
    tokio::time::sleep(DELAY).await;
    assert_eq!(call.await.unwrap().unwrap().status(), StatusCode::OK);
}

#[tokio::test(start_paused = true)]
async fn a_peer_that_is_not_loopback_gets_403_and_the_readiness_is_unchanged() {
    let pod = pod();
    let shedding = pod.gate.shedding();
    let start = Instant::now();
    let (log, _guard) = LogRecorder::install();

    let response = pod.router.oneshot(request("10.0.3.7:4000")).await.unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers().get(CONTENT_TYPE).unwrap(),
        "application/problem+json"
    );
    assert_eq!(Instant::now().duration_since(start), Duration::ZERO);
    assert!(pod.gate.is_ready());
    assert!(!pod.gate.is_draining());
    assert!(!*shedding.borrow());
    assert_eq!(
        log.entries(),
        [
            "WARN a drain request from a peer that is not loopback was refused \
             peer_network=10.0.3.0/24"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_pod_that_stops_during_the_delay_answers_at_once() {
    let pod = pod();
    let start = Instant::now();
    let call = tokio::spawn(pod.router.oneshot(request("127.0.0.1:4000")));
    tokio::time::sleep(Duration::from_secs(2)).await;

    pod.stop.send_replace(true);

    assert_eq!(call.await.unwrap().unwrap().status(), StatusCode::OK);
    assert_eq!(Instant::now().duration_since(start), Duration::from_secs(2));
    assert!(pod.gate.is_draining());
}

#[rstest]
#[case(Duration::from_secs(20), RETIRE_SPREAD)]
#[case(Duration::from_secs(10), RETIRE_SPREAD)]
#[case(Duration::from_secs(6), Duration::from_secs(3))]
#[case(Duration::ZERO, Duration::ZERO)]
fn the_streams_close_over_five_seconds_or_half_the_grace_period(
    #[case] grace: Duration,
    #[case] expected: Duration,
) {
    assert_eq!(retire_spread(grace), expected);
}
