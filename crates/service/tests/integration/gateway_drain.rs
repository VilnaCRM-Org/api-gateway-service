//! Graceful drain of a gateway pod (Story 15.2, FR-86): `service drain` against a running gateway,
//! the loopback rule of `/internal/drain`, the shedding of the connections and the jittered close
//! of the streams at shutdown.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::routing::get;
use http_body_util::{BodyExt as _, Empty};
use hyper::Request;
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use iam_application::{NotReady, PodProbes, PodStatus, ReadinessGate};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{PolicyVersion, Rng};
use service::bootstrap::gateway::drain::{Drain, with_drain};
use service::bootstrap::gateway::shedding::{ConnectionSignals, serve};
use service::bootstrap::gateway::streams::{
    CloseReason, Grant, StreamRecord, StreamSettings, Streams,
};
use test_support::clock::FixedClock;
use test_support::policy_view::{EmptySnapshot, FakePolicyView};
use test_support::rng::FakeRng;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{Instant, timeout};
use tower::ServiceExt as _;

use crate::support::{Scratch, gateway, get_on, said, stderr};

const LIMIT: Duration = Duration::from_secs(5);
const DELAY: Duration = Duration::from_millis(400);

#[test]
fn service_drain_returns_after_the_propagation_delay_and_the_gateway_still_serves_new_connections()
{
    let scratch = Scratch::new();
    let (server, ports) = gateway(&scratch, &[("DRAIN_PROPAGATION_DELAY", "1s")]);
    let listen = format!("127.0.0.1:{}", ports.probe);
    let started = Instant::now();

    let output = scratch.run(
        &["drain"],
        &[
            ("GATEWAY_PROBE_LISTEN", &listen),
            ("DRAIN_PROPAGATION_DELAY", "1s"),
        ],
    );
    let elapsed = started.elapsed();
    let ping = get_on(ports.probe, "/ping");
    let ready = get_on(ports.probe, "/internal/ready");
    let finished = server.terminate();

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert_eq!(ping.status, 200);
    assert_eq!(ready.status, 503);
    assert_eq!(finished.code, Some(0));
}

#[test]
fn service_drain_without_a_gateway_fails_and_an_invalid_delay_is_rejected() {
    let scratch = Scratch::new();

    let unreachable = scratch.run(&["drain"], &[("GATEWAY_PROBE_LISTEN", "127.0.0.1:1")]);
    let invalid = scratch.run(&["drain"], &[("DRAIN_PROPAGATION_DELAY", "0s")]);

    assert_eq!(unreachable.status.code(), Some(1));
    assert!(said(&unreachable).starts_with("command failed: the gateway cannot be reached"));
    assert_eq!(invalid.status.code(), Some(2));
    assert_eq!(
        said(&invalid),
        "DRAIN_PROPAGATION_DELAY: must be a positive duration such as 10m or 90d\n"
    );
}

#[tokio::test]
async fn a_request_to_drain_from_a_peer_that_is_not_loopback_is_403_and_the_readiness_is_unchanged()
{
    let gate = Arc::new(ReadinessGate::new());
    let (_stop, stopping) = watch::channel(false);
    let router = with_drain(
        Router::new(),
        Drain::new(Arc::clone(&gate), DELAY, stopping),
    );
    let mut request = Request::get("/internal/drain").body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo("10.0.3.7:4000".parse::<SocketAddr>().unwrap()));

    let response = router.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(gate.is_ready());
    assert!(!gate.is_draining());
}

async fn ok() -> &'static str {
    "ok"
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves the gateway on a free loopback port"
)]
async fn serve_public(
    gate: &ReadinessGate,
) -> (SocketAddr, watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let router = Router::new().route("/", get(ok));
    let signals = ConnectionSignals::new(stopping, Some(gate.shedding()));
    let server = tokio::spawn(async move {
        serve(listener, router, signals).await.unwrap();
    });
    (address, stop, server)
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test connects to its own gateway on loopback"
)]
async fn connect(address: SocketAddr) -> TcpStream {
    TcpStream::connect(address).await.unwrap()
}

fn request() -> Request<Empty<Bytes>> {
    Request::get("/")
        .header("host", "gateway")
        .body(Empty::new())
        .unwrap()
}

/// One request on a new HTTP/1.1 connection; whether the response says `Connection: close`.
async fn closes_after_the_response(address: SocketAddr) -> bool {
    let (mut sender, connection) = http1::handshake(TokioIo::new(connect(address).await))
        .await
        .unwrap();
    tokio::spawn(async move {
        connection.await.unwrap_or_default();
    });
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let closes = response
        .headers()
        .get("connection")
        .is_some_and(|value| value == "close");
    response.into_body().collect().await.unwrap();
    closes
}

#[tokio::test]
async fn a_drain_fails_readiness_at_once_sends_goaway_serves_new_connections_and_returns_after_the_delay()
 {
    let gate = Arc::new(ReadinessGate::new());
    let (address, stop, server) = serve_public(&gate).await;
    let (_drain_stop, stopping) = watch::channel(false);
    let drain = Drain::new(Arc::clone(&gate), DELAY, stopping);
    let (mut sender, connection) =
        http2::handshake(TokioExecutor::new(), TokioIo::new(connect(address).await))
            .await
            .unwrap();
    let goaway = tokio::spawn(async move { connection.await.unwrap_or_default() });
    sender.ready().await.unwrap();
    sender
        .send_request(request())
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap();
    let status = Arc::new(PodStatus::new());
    status.mark_keys_parsed();
    status.mark_config_gates_passed();
    status.mark_bootstrapped();
    let view =
        FakePolicyView::with_snapshot(Arc::new(EmptySnapshot::at(PolicyVersion::new(5).unwrap())));
    let boot_clock = Arc::new(test_support::boot_clock::FakeBootClock::new());
    let state = Arc::new(iam_application::FreshnessState::new(
        iam_domain::FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
        Arc::<test_support::boot_clock::FakeBootClock>::clone(&boot_clock),
    ));
    state.attach(
        FreshnessProof {
            taken_at: iam_domain::BootClock::now(&*boot_clock),
            watermark: 5,
        },
        PolicyVersion::new(3).unwrap(),
    );
    let probes =
        PodProbes::new(status, state, Arc::new(view)).with_peer_readiness(Arc::clone(&gate));
    assert!(!closes_after_the_response(address).await);

    let started = Instant::now();
    let draining = tokio::spawn(async move { drain.run().await });
    timeout(LIMIT, goaway).await.unwrap().unwrap();

    assert_eq!(probes.ready(), Err(NotReady::Draining));
    assert!(
        closes_after_the_response(address).await,
        "a new connection is still served, and told to leave"
    );
    timeout(LIMIT, draining).await.unwrap().unwrap();
    assert!(started.elapsed() >= DELAY, "{:?}", started.elapsed());
    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap();
}

fn stream_record(subject: &str) -> (StreamRecord, Grant) {
    (
        StreamRecord {
            subject: Some(subject.to_owned()),
            session: None,
            required_keys: Vec::new(),
            scope: "global".to_owned(),
            token_expires_at: None,
            assignment_expires_at: None,
            version: 1,
            route: None,
            service: None,
        },
        Grant {
            principal: None,
            host: "api.example.test".to_owned(),
            method: iam_domain::HttpMethod::Get,
            path: "/events".to_owned(),
            operation: None,
        },
    )
}

#[tokio::test(start_paused = true)]
async fn at_shutdown_the_streams_close_with_going_away_spread_over_five_seconds_by_the_seeded_rng()
{
    let streams = Streams::new(
        StreamSettings {
            idle_timeout: Duration::from_hours(1),
            per_subject: 64,
        },
        Arc::new(FixedClock::at(std::time::SystemTime::UNIX_EPOCH)),
    );
    let handles: Vec<_> = (0..20)
        .map(|index| {
            let (record, grant) = stream_record(&format!("user-{index}"));
            streams.registry().open(record, grant).unwrap()
        })
        .collect();
    let rng: Arc<dyn Rng> = Arc::new(FakeRng::seeded(11));
    let started = Instant::now();

    let watchers: Vec<_> = handles
        .iter()
        .map(|handle| {
            let closed = handle.closed();
            tokio::spawn(async move {
                let reason = closed.await;
                (reason, Instant::now().duration_since(started))
            })
        })
        .collect();

    streams.retire(rng.as_ref(), Duration::from_secs(5)).await;
    let mut ends = Vec::new();
    for watcher in watchers {
        ends.push(watcher.await.unwrap());
    }

    assert_eq!(ends.len(), 20);
    assert!(
        ends.iter()
            .all(|(reason, at)| *reason == CloseReason::GoingAway && *at <= Duration::from_secs(5))
    );
    let mut moments: Vec<Duration> = ends.iter().map(|(_reason, at)| *at).collect();
    moments.sort_unstable();
    moments.dedup();
    assert!(moments.len() >= 10, "the closes are spread: {moments:?}");
    assert!(streams.registry().is_empty());
}
