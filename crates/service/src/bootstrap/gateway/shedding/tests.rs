use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::routing::get;
use axum::{Extension, Router};
use http_body_util::{BodyExt as _, Empty};
use hyper::client::conn::{http1, http2};
use hyper::{Request, StatusCode, Version};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use test_support::log::LogRecorder;

use super::{
    BoxError, ClientAddress, ConnectionSignals, Edge, EdgeLimits, InFlight, RequestCount, layered,
    log_ended, serve, serve_with_edge,
};
use crate::bootstrap::gateway::edge::{SubjectClaims, proxy};
use crate::config::{ClientAddressSettings, TrustedPeers};

const LIMIT: Duration = Duration::from_secs(5);

struct Rig {
    address: SocketAddr,
    stop: watch::Sender<bool>,
    shed: watch::Sender<bool>,
    server: JoinHandle<io::Result<()>>,
}

async fn ok() -> &'static str {
    "ok"
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test serves the gateway on a free loopback port"
)]
async fn start() -> Rig {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let (shed, shedding) = watch::channel(false);
    let router = Router::new().route("/", get(ok));
    let server = tokio::spawn(serve(
        listener,
        router,
        ConnectionSignals { stopping, shedding },
    ));
    Rig {
        address,
        stop,
        shed,
        server,
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test connects to its own gateway on loopback"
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

async fn h1(address: SocketAddr) -> (http1::SendRequest<Empty<Bytes>>, JoinHandle<()>) {
    let (sender, connection) = http1::handshake(TokioIo::new(connect(address).await))
        .await
        .unwrap();
    let ended = tokio::spawn(async move {
        connection.await.unwrap_or_default();
    });
    (sender, ended)
}

async fn h2(address: SocketAddr) -> (http2::SendRequest<Empty<Bytes>>, JoinHandle<()>) {
    let (sender, connection) =
        http2::handshake(TokioExecutor::new(), TokioIo::new(connect(address).await))
            .await
            .unwrap();
    let ended = tokio::spawn(async move {
        connection.await.unwrap_or_default();
    });
    (sender, ended)
}

#[tokio::test]
async fn a_pod_that_does_not_shed_keeps_its_http1_connections_alive() {
    let rig = start().await;
    let (mut sender, _ended) = h1(rig.address).await;

    for _ in 0..2 {
        sender.ready().await.unwrap();
        let response = sender.send_request(request()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("connection").is_none());
        response.into_body().collect().await.unwrap();
    }
}

#[tokio::test]
async fn a_pod_that_sheds_sends_connection_close_on_the_next_http1_response() {
    let rig = start().await;
    let (mut sender, ended) = h1(rig.address).await;
    sender.ready().await.unwrap();
    sender
        .send_request(request())
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap();

    rig.shed.send_replace(true);
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("connection").unwrap(), "close");
    response.into_body().collect().await.unwrap();
    timeout(LIMIT, ended).await.unwrap().unwrap();
    assert!(sender.ready().await.is_err());
}

#[tokio::test]
async fn a_pod_that_sheds_sends_goaway_on_its_http2_connections() {
    let rig = start().await;
    let (mut sender, ended) = h2(rig.address).await;
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    assert_eq!(response.version(), Version::HTTP_2);
    response.into_body().collect().await.unwrap();

    rig.shed.send_replace(true);

    timeout(LIMIT, ended).await.unwrap().unwrap();
    assert!(sender.ready().await.is_err());
}

#[tokio::test]
async fn an_http2_connection_that_arrives_while_the_pod_sheds_is_served_and_then_told_to_leave() {
    let rig = start().await;
    rig.shed.send_replace(true);
    let (mut sender, ended) = h2(rig.address).await;

    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().collect().await.unwrap();

    timeout(LIMIT, ended).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_pod_that_stops_shuts_every_connection_down_and_returns() {
    let rig = start().await;
    let (mut first, first_ended) = h1(rig.address).await;
    let (mut second, second_ended) = h2(rig.address).await;
    first.ready().await.unwrap();
    first
        .send_request(request())
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap();
    second.ready().await.unwrap();
    second
        .send_request(request())
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap();

    rig.stop.send_replace(true);

    timeout(LIMIT, rig.server).await.unwrap().unwrap().unwrap();
    timeout(LIMIT, first_ended).await.unwrap().unwrap();
    timeout(LIMIT, second_ended).await.unwrap().unwrap();
}

#[tokio::test]
async fn signals_without_a_shedding_flag_never_shed() {
    let (stop, stopping) = watch::channel(false);
    let signals = ConnectionSignals::new(stopping, None);

    assert!(!*signals.shedding.borrow());
    assert!(!*signals.stopping.borrow());
    stop.send_replace(true);
    assert!(*signals.stopping.borrow());
}

#[tokio::test]
async fn signals_over_a_shedding_flag_follow_it() {
    let (_stop, stopping) = watch::channel(false);
    let (shed, shedding) = watch::channel(false);
    let signals = ConnectionSignals::new(stopping, Some(shedding));

    shed.send_replace(true);

    assert!(*signals.shedding.borrow());
}

#[test]
fn a_connection_that_ends_with_an_error_is_logged_and_one_that_ends_well_is_not() {
    let failed: Result<(), BoxError> = Err(Box::new(io::Error::other("reset by peer")));
    let (recorder, guard) = LogRecorder::install();

    log_ended(&Ok(()));
    log_ended(&failed);
    drop(guard);

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].message, "a connection ended with an error");
}

#[tokio::test]
#[expect(
    clippy::disallowed_methods,
    reason = "a test serves the gateway on a free loopback port"
)]
async fn a_server_without_a_shedding_flag_serves_until_it_stops() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let router = Router::new().route("/", get(ok));
    let server = tokio::spawn(serve(
        listener,
        router,
        ConnectionSignals::new(stopping, None),
    ));
    let (mut sender, ended) = h1(address).await;
    sender.ready().await.unwrap();

    let response = sender.send_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("connection").is_none());
    response.into_body().collect().await.unwrap();
    stop.send_replace(true);

    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
    timeout(LIMIT, ended).await.unwrap().unwrap();
}

async fn client_of(Extension(client): Extension<ClientAddress>) -> String {
    client.ip().to_string()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test serves the gateway on a free loopback port"
)]
#[tokio::test]
async fn every_request_carries_the_address_of_its_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let router = Router::new().route("/", get(client_of));
    let server = tokio::spawn(serve(
        listener,
        router,
        ConnectionSignals::new(stopping, None),
    ));
    let (mut sender, _ended) = h1(address).await;

    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();

    assert_eq!(body, "127.0.0.1");
    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test serves the gateway on a free loopback port"
)]
async fn start_edge(edge: Edge) -> (SocketAddr, watch::Sender<bool>, JoinHandle<io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let router = Router::new().route("/", get(client_of));
    let server = tokio::spawn(serve_with_edge(
        listener,
        router,
        ConnectionSignals::new(stopping, None),
        edge,
    ));
    (address, stop, server)
}

/// A Proxy Protocol v2 header with `command` that names `client` over TCP and IPv4.
fn proxy_header(command: u8, client: [u8; 4]) -> Vec<u8> {
    let mut header = proxy::SIGNATURE.to_vec();
    header.extend([0x20 | command, 0x11, 0x00, 0x0C]);
    header.extend(client);
    header.extend([10, 0, 0, 1]);
    header.extend([0x30, 0x39, 0x01, 0xBB]);
    header
}

async fn answer_after(header: &[u8], address: SocketAddr) -> String {
    let mut stream = connect(address).await;
    stream.write_all(header).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nhost: gateway\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut text = String::new();
    // A refused connection may end with a reset rather than an orderly close.
    timeout(LIMIT, stream.read_to_string(&mut text))
        .await
        .unwrap()
        .unwrap_or_default();
    text
}

#[tokio::test]
async fn a_connection_that_reached_its_age_is_shut_down_gracefully() {
    let limits = EdgeLimits {
        connection_age: Duration::from_millis(100),
        age_jitter_percent: 0,
        ..EdgeLimits::default()
    };
    let (address, stop, server) = start_edge(Edge::new(limits, false, None)).await;
    let (mut sender, ended) = h1(address).await;
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().collect().await.unwrap();

    timeout(LIMIT, ended).await.unwrap().unwrap();

    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn the_address_of_the_proxy_header_is_the_client_of_the_connection() {
    let edge = Edge::new(EdgeLimits::default(), true, None).reading_header_in_serve(true);
    let (address, stop, server) = start_edge(edge).await;

    let proxied = answer_after(&proxy_header(1, [203, 0, 113, 9]), address).await;
    let local = answer_after(&proxy_header(0, [203, 0, 113, 9]), address).await;

    assert!(proxied.ends_with("203.0.113.9"), "{proxied}");
    assert!(local.ends_with("127.0.0.1"), "{local}");
    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_connection_without_a_valid_proxy_header_is_closed_without_an_answer() {
    let edge = Edge::new(EdgeLimits::default(), true, None).reading_header_in_serve(true);
    let (address, stop, server) = start_edge(edge).await;

    let answer = answer_after(b"", address).await;

    assert_eq!(answer, "");
    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn an_address_at_its_connection_limit_is_closed_without_a_byte() {
    let limits = EdgeLimits {
        connections_per_ip: 1,
        ..EdgeLimits::default()
    };
    let (address, stop, server) = start_edge(Edge::new(limits, false, None)).await;
    let (mut sender, _ended) = h1(address).await;
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    response.into_body().collect().await.unwrap();

    let (log, _guard) = LogRecorder::install();
    let mut second = connect(address).await;
    let mut received = Vec::new();
    timeout(LIMIT, second.read_to_end(&mut received))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(received, Vec::<u8>::new());
    let refused = "DEBUG connection refused: the client address holds too many connections \
                   peer_network=127.0.0.0/24";
    let entries = log.entries();
    assert!(entries.iter().any(|entry| entry == refused), "{entries:?}");
    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_connection_that_carries_too_many_requests_is_shut_down_at_the_next_tick() {
    let limits = EdgeLimits {
        early_requests: 1,
        ..EdgeLimits::default()
    };
    let (address, stop, server) = start_edge(Edge::new(limits, false, None)).await;
    let (mut sender, ended) = h1(address).await;
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().collect().await.unwrap();

    timeout(LIMIT, ended).await.unwrap().unwrap();

    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

async fn requests_of(Extension(requests): Extension<RequestCount>) -> String {
    requests.seen().to_string()
}

async fn send(sender: &mut http1::SendRequest<Empty<Bytes>>) -> Bytes {
    sender.ready().await.unwrap();
    let response = sender.send_request(request()).await.unwrap();
    response.into_body().collect().await.unwrap().to_bytes()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test serves the gateway on a free loopback port"
)]
#[tokio::test]
async fn the_layers_built_once_serve_every_connection_with_its_own_request_count() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let router = Router::new().route("/", get(requests_of));
    let server = tokio::spawn(serve(
        listener,
        router,
        ConnectionSignals::new(stopping, None),
    ));
    let (mut first, _first_ended) = h1(address).await;
    let (mut second, _second_ended) = h1(address).await;

    assert_eq!(send(&mut first).await, "1");
    assert_eq!(send(&mut first).await, "2");
    assert_eq!(send(&mut second).await, "1");
    assert_eq!(send(&mut first).await, "3");

    stop.send_replace(true);
    timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_request_without_the_context_of_a_connection_is_served_without_it() {
    let router = layered(Router::new().route("/", get(ok)));
    let request = Request::get("/").body(axum::body::Body::empty()).unwrap();

    let response = tower::ServiceExt::oneshot(router, request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("connection").is_none());
}

/// An edge with `limits` that reads the client address from `x-edge-client-ip` of the peers in
/// `networks`.
fn behind_a_proxy(limits: EdgeLimits, networks: &str) -> Edge {
    Edge::new(limits, false, None).with_client_address(ClientAddressSettings {
        header: Some("x-edge-client-ip".parse().unwrap()),
        trusted: TrustedPeers::parse(networks).unwrap(),
    })
}

/// A response whose body never ends.
async fn endless() -> axum::body::Body {
    axum::body::Body::from_stream(futures_util::stream::pending::<io::Result<Bytes>>())
}

/// What a request of the pool saw: its client, whether the record names it, whether the address
/// is over its limit and whether the header that named it is still there.
async fn seen_of(
    Extension(client): Extension<ClientAddress>,
    Extension(claims): Extension<Arc<SubjectClaims>>,
    headers: axum::http::HeaderMap,
) -> String {
    format!(
        "{} recorded={} refused={} header={}",
        client.ip(),
        client.for_record().is_some(),
        claims.address_refused(),
        headers.contains_key("x-edge-client-ip")
    )
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test serves the gateway on a free loopback port"
)]
async fn start_behind(edge: Edge) -> (SocketAddr, watch::Sender<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopping) = watch::channel(false);
    let router = Router::new()
        .route("/", get(seen_of))
        .route("/endless", get(endless));
    drop(tokio::spawn(serve_with_edge(
        listener,
        router,
        ConnectionSignals::new(stopping, None),
        edge,
    )));
    (address, stop)
}

/// The response to a request that names `client`.
async fn send_for(
    sender: &mut http1::SendRequest<Empty<Bytes>>,
    client: &str,
) -> hyper::Response<hyper::body::Incoming> {
    sender.ready().await.unwrap();
    let mut request = request();
    request
        .headers_mut()
        .insert("x-edge-client-ip", client.parse().unwrap());
    sender.send_request(request).await.unwrap()
}

async fn text_of(response: hyper::Response<hyper::body::Incoming>) -> String {
    let body = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn every_request_of_the_pool_has_the_client_that_its_header_names() {
    let limits = EdgeLimits {
        connections_per_ip: 0,
        early_requests: 1,
        ..EdgeLimits::default()
    };
    let (address, _stop) = start_behind(behind_a_proxy(limits, "127.0.0.0/8")).await;
    let (mut sender, ended) = h1(address).await;

    for client in ["203.0.113.7", "2001:db8::7"] {
        let response = send_for(&mut sender, client).await;
        assert!(response.headers().contains_key("content-length"));
        assert_eq!(
            text_of(response).await,
            format!("{client} recorded=true refused=false header=false")
        );
    }
    tokio::time::sleep(Duration::from_millis(1_200)).await;

    assert!(!ended.is_finished());
}

#[tokio::test]
async fn a_request_of_the_pool_counts_until_its_response_ended() {
    let limits = EdgeLimits {
        in_flight_per_ip: 1,
        ..EdgeLimits::default()
    };
    let (address, _stop) = start_behind(behind_a_proxy(limits, "127.0.0.0/8")).await;
    let (mut slow, _slow_ended) = h1(address).await;
    let (mut next, _next_ended) = h1(address).await;
    let mut endless = request();
    *endless.uri_mut() = "/endless".parse().unwrap();
    endless
        .headers_mut()
        .insert("x-edge-client-ip", "203.0.113.7".parse().unwrap());

    let unread = slow.send_request(endless).await.unwrap();

    let refused = text_of(send_for(&mut next, "203.0.113.7").await).await;
    assert_eq!(
        refused,
        "203.0.113.7 recorded=true refused=true header=false"
    );
    drop((unread, slow));
    let accepted = timeout(LIMIT, async {
        while text_of(send_for(&mut next, "203.0.113.7").await).await == refused {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    assert!(accepted.await.is_ok(), "the ended response still counts");
}

#[tokio::test]
async fn a_peer_outside_the_networks_keeps_its_address_and_the_limits_of_its_connections() {
    let limits = EdgeLimits {
        connections_per_ip: 1,
        connections_per_edge: 0,
        in_flight_per_ip: 0,
        ..EdgeLimits::default()
    };
    let (address, _stop) = start_behind(behind_a_proxy(limits, "10.42.0.0/16")).await;
    let (mut sender, _ended) = h1(address).await;

    let response = send_for(&mut sender, "203.0.113.7").await;

    assert_eq!(
        text_of(response).await,
        "127.0.0.1 recorded=true refused=false header=false"
    );
    assert_eq!(answer_after(b"", address).await, "");
}

#[tokio::test]
async fn a_request_is_in_flight_until_its_response_is_dropped() {
    let edge = Edge::new(
        EdgeLimits {
            in_flight_per_ip: 1,
            ..EdgeLimits::default()
        },
        false,
        None,
    );
    let client = std::net::IpAddr::from([203, 0, 113, 7]);
    let router = layered(Router::new().route("/", get(ok)));
    let mut request = Request::get("/").body(axum::body::Body::empty()).unwrap();
    request.extensions_mut().insert(InFlight {
        _claims: edge.request_claims(client),
    });

    let response = tower::ServiceExt::oneshot(router, request).await.unwrap();

    assert!(edge.request_claims(client).address_refused());
    assert_eq!(
        hyper::body::Body::size_hint(response.body()).exact(),
        Some(2)
    );
    assert!(!hyper::body::Body::is_end_stream(response.body()));
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        "ok"
    );
    assert!(!edge.request_claims(client).address_refused());
}

#[tokio::test]
async fn a_held_response_without_a_body_ends_with_its_head() {
    let edge = Edge::new(EdgeLimits::default(), false, None);
    let client = std::net::IpAddr::from([203, 0, 113, 7]);
    let router = layered(Router::new().route("/", get(async || StatusCode::NO_CONTENT)));
    let mut request = Request::get("/").body(axum::body::Body::empty()).unwrap();
    request.extensions_mut().insert(InFlight {
        _claims: edge.request_claims(client),
    });

    let response = tower::ServiceExt::oneshot(router, request).await.unwrap();

    assert!(hyper::body::Body::is_end_stream(response.body()));
}
