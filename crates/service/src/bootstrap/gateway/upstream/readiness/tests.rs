use std::net::SocketAddr;
use std::sync::Arc;

use axum::http::uri::PathAndQuery;
use iam_application::{EndpointDirectory, ZoneSource};
use iam_domain::WatchTarget;
use test_support::log::LogRecorder;
use test_support::rng::FakeRng;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::super::HyperUpstreamForwarder;

fn forwarder(router: Option<SocketAddr>) -> HyperUpstreamForwarder {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "vilnacrm".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(5)))
        .with_router(router)
}

#[expect(
    clippy::disallowed_methods,
    reason = "a unit test serves one scripted readiness answer on a free loopback port"
)]
async fn loopback_listener() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

/// Accepts one connection, keeps the request head it read and answers `reply`.
fn script(listener: TcpListener, reply: &'static [u8]) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let (mut socket, _peer) = listener.accept().await.unwrap();
        let mut head = [0_u8; 2048];
        let read = socket.read(&mut head).await.unwrap();
        socket.write_all(reply).await.unwrap();
        socket.shutdown().await.unwrap();
        String::from_utf8_lossy(&head[..read]).into_owned()
    })
}

fn readiness() -> PathAndQuery {
    PathAndQuery::from_static("/readiness")
}

#[tokio::test]
async fn a_2xx_answer_of_the_router_is_ready_and_the_request_is_a_get_of_the_path() {
    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    let seen = script(
        listener,
        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
    );

    let ready = forwarder(Some(address)).router_ready(&readiness()).await;

    assert!(ready);
    let head = seen.await.unwrap();
    assert!(head.starts_with("GET /readiness HTTP/1.1\r\n"), "{head}");
}

#[tokio::test]
async fn a_503_answer_of_the_router_is_not_ready() {
    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    let _seen = script(
        listener,
        b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    );

    assert!(!forwarder(Some(address)).router_ready(&readiness()).await);
}

#[tokio::test]
async fn a_refused_connection_is_logged_and_not_ready() {
    let listener = loopback_listener().await;
    let address = listener.local_addr().unwrap();
    drop(listener);
    let (log, _guard) = LogRecorder::install();

    assert!(!forwarder(Some(address)).router_ready(&readiness()).await);
    let failure = log.only_failure();
    assert!(
        failure.starts_with(
            "WARN the federation router is not ready operation=router.ready dependency=upstream \
             error.kind=connection_refused error=client error (Connect)"
        ),
        "{failure}"
    );
}

#[tokio::test]
async fn without_a_router_nothing_is_ready() {
    assert!(!forwarder(None).router_ready(&readiness()).await);
}
