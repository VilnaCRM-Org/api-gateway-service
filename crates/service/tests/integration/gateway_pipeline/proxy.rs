//! The pipeline with the production [`HyperUpstreamForwarder`] against fake upstreams on loopback
//! sockets (Story 10.3): the response is relayed unchanged, and a body above the limit of the
//! route, a refused connection and a connect that never completes are answered 413, 502 and 504.
//! The residence p99 of warm REST requests stays within the rig budget of NFR-33 (story 3.2 of #23).
//! No database is involved: the decision and the forwarding come from the snapshot alone.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, VARY,
};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use http_body_util::BodyExt as _;
use iam_application::{EndpointDirectory, ZoneSource};
use iam_domain::{
    EndpointConditions, EndpointParts, EndpointSlice, UpstreamEndpoint, WatchTarget, Zone,
};
use service::bootstrap::gateway::metrics::Metrics;
use service::bootstrap::gateway::probe;
use service::bootstrap::gateway::upstream::HyperUpstreamForwarder;
use test_support::boot_clock::FakeBootClock;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::log::LogRecorder;
use test_support::rng::FakeRng;
use test_support::seed::TestRng;
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tower::ServiceExt as _;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

use super::{GOOD, HOST, pipeline_over, snapshot};

/// The route limit of the fixtures: 1 MiB.
const LIMIT: usize = 1_048_576;

/// The pipeline over a snapshot whose upstream `users` has one endpoint at `address`.
fn proxy_to(address: SocketAddr) -> Router {
    let mut rng = TestRng::from_env();
    proxy_over(address, snapshot(&mut rng, true)).0
}

/// The pipeline over `state`, whose upstream `users` has one endpoint at `address`, with the boot
/// clock it runs on.
pub(super) fn proxy_over(
    address: SocketAddr,
    state: GatewaySnapshot,
) -> (Router, Arc<FakeBootClock>) {
    let forwarder = forwarder_to(address);
    let view = Arc::new(CountingPolicyView::serving(state));
    let (router, clock, _freshness) = pipeline_over(&view, forwarder, None);
    (router, clock)
}

/// The production forwarder, whose upstream `users` has one endpoint at `address`.
pub(super) fn forwarder_to(address: SocketAddr) -> Arc<HyperUpstreamForwarder> {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "platform".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    directory.replace(
        &WatchTarget {
            namespace: "platform".to_owned(),
            service: "users-service".to_owned(),
        },
        vec![EndpointSlice {
            name: "slice".to_owned(),
            endpoints: vec![UpstreamEndpoint::new(EndpointParts {
                address: address.ip().to_string(),
                port: address.port(),
                zone: None,
                pod: None,
                conditions: EndpointConditions::healthy(),
            })],
        }],
    );
    Arc::new(HyperUpstreamForwarder::new(
        directory.view(),
        true,
        Arc::new(FakeRng::seeded(1)),
    ))
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake upstream on a free loopback port"
)]
async fn bound() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

/// What the fake upstream saw: the number of requests that reached it.
#[derive(Debug, Clone, Default)]
struct Seen(Arc<AtomicUsize>);

async fn answer(State(seen): State<Seen>, body: Bytes) -> Response {
    seen.0.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::CREATED,
        [("x-upstream", "yes")],
        format!("upstream got {} bytes", body.len()),
    )
        .into_response()
}

/// Serves a fake upstream and returns its address with the counter of the requests it saw.
async fn upstream_answering() -> (SocketAddr, Seen) {
    let seen = Seen::default();
    let router = Router::new()
        .route("/api/users/{id}", get(answer))
        .with_state(seen.clone());
    let listener = bound().await;
    let address = listener.local_addr().unwrap();
    drop(tokio::spawn(
        async move { axum::serve(listener, router).await },
    ));
    (address, seen)
}

fn request(body: Body, length: Option<usize>) -> Request<Body> {
    let mut builder = Request::get("/api/users/42")
        .header("host", HOST)
        .header(AUTHORIZATION, format!("Bearer {GOOD}"));
    if let Some(length) = length {
        builder = builder.header(CONTENT_LENGTH, length);
    }
    builder.body(body).unwrap()
}

async fn text(response: Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn the_response_of_the_upstream_is_relayed_unchanged() {
    let (address, seen) = upstream_answering().await;

    let response = proxy_to(address)
        .oneshot(request(Body::from("hello"), Some(5)))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()["x-upstream"], "yes");
    assert_eq!(text(response).await, "upstream got 5 bytes");
    assert_eq!(seen.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_body_declared_above_the_limit_is_a_413_and_the_upstream_sees_nothing() {
    let (address, seen) = upstream_answering().await;

    let response = proxy_to(address)
        .oneshot(request(Body::from(vec![0_u8; LIMIT + 1]), Some(LIMIT + 1)))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(seen.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_body_above_the_limit_without_a_declared_length_is_a_413() {
    let (address, _seen) = upstream_answering().await;

    let response = proxy_to(address)
        .oneshot(request(Body::from(vec![0_u8; LIMIT + 1]), None))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_refused_connection_is_a_502() {
    let listener = bound().await;
    let address = listener.local_addr().unwrap();
    drop(listener);

    let response = proxy_to(address)
        .oneshot(request(Body::empty(), None))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

/// A listener on `[::1]` whose queue of connections is full and that never accepts: a connect to
/// it stays pending until the streams drop.
#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake upstream on a free loopback port"
)]
async fn blocked_listener() -> (TcpListener, SocketAddr, Vec<TcpStream>) {
    let socket = TcpSocket::new_v6().unwrap();
    socket.bind("[::1]:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let address = listener.local_addr().unwrap();
    let mut queued = Vec::new();
    for _ in 0..2 {
        queued.push(TcpStream::connect(address).await.unwrap());
    }
    (listener, address, queued)
}

#[tokio::test]
async fn a_connect_that_never_completes_is_a_504() {
    let (listener, address, queued) = blocked_listener().await;

    let response = proxy_to(address)
        .oneshot(request(Body::empty(), None))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    drop((listener, queued));
}

/// The production forwarder of a pod in `zone-a` whose only endpoint, at `address`, is in `zone-b`.
fn forwarder_across_zones(address: SocketAddr) -> Arc<HyperUpstreamForwarder> {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "platform".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: Some(Zone::new("zone-a").unwrap()),
    });
    directory.replace(
        &WatchTarget {
            namespace: "platform".to_owned(),
            service: "users-service".to_owned(),
        },
        vec![EndpointSlice {
            name: "slice".to_owned(),
            endpoints: vec![UpstreamEndpoint::new(EndpointParts {
                address: address.ip().to_string(),
                port: address.port(),
                zone: Some(Zone::new("zone-b").unwrap()),
                pod: None,
                conditions: EndpointConditions::healthy(),
            })],
        }],
    );
    Arc::new(HyperUpstreamForwarder::new(
        directory.view(),
        false,
        Arc::new(FakeRng::seeded(1)),
    ))
}

/// The value after `prefix` on the line of the text that starts with it.
fn number_after(text: &str, prefix: &str) -> f64 {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("{prefix} is missing from\n{text}"))
        .trim()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn proxied_requests_show_up_on_the_probe_listener_with_plausible_counts() {
    let _recording =
        tracing::subscriber::set_default(Registry::default().with(Metrics::global().layer()));
    let (address, seen) = upstream_answering().await;
    let mut rng = TestRng::from_env();
    let view = Arc::new(CountingPolicyView::serving(snapshot(&mut rng, true)));
    let (router, _clock, _freshness) = pipeline_over(&view, forwarder_across_zones(address), None);
    for _ in 0..4 {
        let response = router
            .clone()
            .oneshot(request(Body::empty(), None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        drop(text(response).await);
    }

    let scraped = probe::router()
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(scraped.status(), StatusCode::OK);
    let metrics = text(scraped).await;

    assert_eq!(seen.0.load(Ordering::SeqCst), 4);
    assert_eq!(
        number_after(&metrics, "gateway_residence_seconds_count "),
        4.0
    );
    assert!(number_after(&metrics, "gateway_residence_seconds_sum ") > 0.0);
    assert_eq!(
        number_after(&metrics, "upstream_rtt_seconds_count{zone=\"zone-b\"} "),
        4.0
    );
    assert!(metrics.contains("upstream_rtt_seconds_bucket{zone=\"zone-b\",le=\"+Inf\"} 4\n"));
    assert_eq!(number_after(&metrics, "upstream_cross_zone_ratio "), 1.0);
    let hit_ratio = number_after(&metrics, "token_memo_hit_ratio ");
    assert!(
        (0.5..=1.0).contains(&hit_ratio),
        "one verification, then the memo: {hit_ratio}"
    );
}

/// The rig budget of NFR-33: the residence p99 of a warm REST request in this integration rig.
///
/// NFR-33 asks for a p99 of at most 1 ms on a release build in a pod at no more than 60% CPU, and
/// the benchmark of Story 16.7 measures that target. This rig runs a debug or coverage build on a
/// shared 4-core host, where the coverage build measured p99 0.41 to 1.36 ms over 1,000 requests
/// (docs/operations.md); 3 ms is about 2.2 times the worst of those runs, so the test catches a
/// regression of the residence path without asserting the pod target on a host that is not a pod.
const NFR_33_RIG_RESIDENCE_P99: Duration = Duration::from_millis(3);

/// The warm requests whose residence the test measures.
const MEASURED_REQUESTS: usize = 1_000;

/// The requests that warm the connection pool, the token memo and the allocator first.
const WARM_UP_REQUESTS: usize = 50;

/// Sends one REST request through `router` and reads the whole response.
async fn proxied(router: &Router) {
    let response = router
        .clone()
        .oneshot(request(Body::empty(), None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    drop(text(response).await);
}

#[tokio::test]
async fn warm_rest_residence_p99_stays_within_the_rig_budget_of_nfr_33() {
    let (address, seen) = upstream_answering().await;
    let router = proxy_to(address);
    for _ in 0..WARM_UP_REQUESTS {
        proxied(&router).await;
    }
    let (recorder, guard) = LogRecorder::install();

    for _ in 0..MEASURED_REQUESTS {
        proxied(&router).await;
    }
    drop(guard);

    let mut residences: Vec<Duration> = recorder
        .lines()
        .iter()
        .filter(|line| line.field("metric") == Some("gateway_residence_seconds"))
        .map(|line| Duration::from_secs_f64(line.field("seconds").unwrap().parse().unwrap()))
        .collect();
    assert_eq!(residences.len(), MEASURED_REQUESTS);
    assert_eq!(
        seen.0.load(Ordering::SeqCst),
        WARM_UP_REQUESTS + MEASURED_REQUESTS
    );
    residences.sort();
    let p99 = residences[residences.len() * 99 / 100];
    println!(
        "warm REST: residence p99 {p99:?} over {MEASURED_REQUESTS} requests against the NFR-33 rig budget of {NFR_33_RIG_RESIDENCE_P99:?} (pod target 1 ms, Story 16.7)"
    );
    assert!(
        p99 <= NFR_33_RIG_RESIDENCE_P99,
        "NFR-33: warm REST residence p99 {p99:?} exceeds the rig budget of {NFR_33_RIG_RESIDENCE_P99:?}"
    );
}

/// What a fake upstream with a large JSON answer received: the `Accept-Encoding` of its requests.
#[derive(Debug, Clone, Default)]
struct Accepted(Arc<std::sync::Mutex<Vec<Option<String>>>>);

async fn large_answer(State(accepted): State<Accepted>, headers: HeaderMap) -> Response {
    accepted
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(
            headers
                .get(ACCEPT_ENCODING)
                .map(|value| value.to_str().unwrap().to_owned()),
        );
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        format!(r#"{{"data":"{}"}}"#, "x".repeat(10 * 1024)),
    )
        .into_response()
}

#[tokio::test]
async fn a_large_response_of_a_route_not_flagged_federated_is_relayed_uncompressed() {
    let accepted = Accepted::default();
    let upstream = Router::new()
        .route("/api/users/{id}", get(large_answer))
        .with_state(accepted.clone());
    let listener = bound().await;
    let address = listener.local_addr().unwrap();
    drop(tokio::spawn(async move {
        axum::serve(listener, upstream).await
    }));
    let mut sent = request(Body::empty(), None);
    sent.headers_mut().insert(
        ACCEPT_ENCODING,
        axum::http::HeaderValue::from_static("zstd, br, gzip"),
    );

    let response = proxy_to(address).oneshot(sent).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get(CONTENT_ENCODING).is_none());
    assert!(response.headers().get(VARY).is_none());
    assert_eq!(text(response).await.len(), 10 * 1024 + 11);
    assert_eq!(
        accepted
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        [Some("zstd, br, gzip".to_owned())]
    );
}
