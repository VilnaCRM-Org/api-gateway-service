//! The compression of federated responses at the edge (Story 8.8 of issue #27), in process, with
//! the production forwarder and a fake router that answers a fixed body: the router is asked for
//! `identity`, and the gateway compresses its answer by the client's `Accept-Encoding`.

use std::convert::Infallible;
use std::future::ready;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, VARY};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::post;
use http_body_util::BodyExt as _;
use iam_application::ParseBudgetSettings;
use tower::{Layer as _, ServiceExt as _, service_fn};
use tower_http::decompression::DecompressionLayer;

use super::{
    GOOD, Gateway, QUERY, STUB_AND_IAM, bound, forwarder, gateway_over, graphql, send, snapshot,
};

/// What the fake router answers and the `Accept-Encoding` of every request it received.
#[derive(Debug, Clone)]
struct FakeRouter {
    body: Bytes,
    encoding: Option<&'static str>,
    accepted: Arc<Mutex<Vec<Option<HeaderValue>>>>,
}

impl FakeRouter {
    fn accepted(&self) -> Vec<Option<HeaderValue>> {
        self.accepted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn answer(State(router): State<FakeRouter>, headers: HeaderMap) -> Response {
    router
        .accepted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(headers.get(ACCEPT_ENCODING).cloned());
    let mut response = (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        router.body.clone(),
    )
        .into_response();
    if let Some(encoding) = router.encoding {
        response
            .headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
    }
    response
}

/// A JSON body of `size` bytes.
fn json_of(size: usize) -> Bytes {
    Bytes::from(format!(
        r#"{{"data":"{}"}}"#,
        "x".repeat(size.saturating_sub(11))
    ))
}

/// The gateway over the golden supergraph, forwarding to a fake router that answers `body`, with
/// `Content-Encoding: encoding` when given.
async fn gateway_routing_to(body: Bytes, encoding: Option<&'static str>) -> (Gateway, FakeRouter) {
    let fake = FakeRouter {
        body,
        encoding,
        accepted: Arc::default(),
    };
    let app = Router::new()
        .route("/graphql", post(answer))
        .with_state(fake.clone());
    let listener = bound().await;
    let address: SocketAddr = listener.local_addr().unwrap();
    drop(tokio::spawn(
        async move { axum::serve(listener, app).await },
    ));
    let gateway = gateway_over(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder(Some(address)),
        ParseBudgetSettings::default(),
    );
    (gateway, fake)
}

/// The allowed query of `USER`, accepting `accepted` when given.
fn query_accepting(accepted: Option<&str>) -> Request<Body> {
    let mut request = graphql("/graphql", Some(GOOD), QUERY);
    if let Some(accepted) = accepted {
        request
            .headers_mut()
            .insert(ACCEPT_ENCODING, HeaderValue::from_str(accepted).unwrap());
    }
    request
}

/// The body of `response` decoded by its `Content-Encoding`.
async fn decoded(response: Response) -> Bytes {
    let mut held = Some(response);
    let service = DecompressionLayer::new().layer(service_fn(move |_request: Request<()>| {
        ready(Ok::<_, Infallible>(held.take().unwrap()))
    }));
    let response = service.oneshot(Request::new(())).await.unwrap();
    response.into_body().collect().await.unwrap().to_bytes()
}

fn encoding_of(response: &Response) -> Option<&str> {
    response
        .headers()
        .get(CONTENT_ENCODING)
        .map(|value| value.to_str().unwrap())
}

// AC1

#[tokio::test]
async fn a_large_federated_response_is_compressed_with_the_coding_the_client_prefers() {
    let body = json_of(10 * 1024);
    let (gateway, _router) = gateway_routing_to(body.clone(), None).await;

    for (accepted, expected) in [
        ("zstd, br, gzip", "zstd"),
        ("gzip", "gzip"),
        ("br;q=0.9, gzip;q=0.5", "br"),
    ] {
        let response = send(&gateway, query_accepting(Some(accepted))).await;

        assert_eq!(response.status(), StatusCode::OK, "{accepted}");
        assert_eq!(encoding_of(&response), Some(expected), "{accepted}");
        assert_eq!(response.headers()[VARY], "accept-encoding", "{accepted}");
        assert_eq!(decoded(response).await, body, "{accepted}");
    }
}

// AC2

#[tokio::test]
async fn a_small_response_or_one_without_an_acceptable_coding_is_relayed_uncompressed() {
    let small = json_of(1_023);
    let (small_gateway, _small) = gateway_routing_to(small.clone(), None).await;
    let large = json_of(10 * 1024);
    let (large_gateway, _large) = gateway_routing_to(large.clone(), None).await;

    let below = send(&small_gateway, query_accepting(Some("zstd, br, gzip"))).await;
    assert_eq!(encoding_of(&below), None);
    assert_eq!(below.into_body().collect().await.unwrap().to_bytes(), small);

    for accepted in [
        None,
        Some("deflate"),
        Some("identity"),
        Some("gzip;q=0, identity;q=0"),
    ] {
        let response = send(&large_gateway, query_accepting(accepted)).await;

        assert_eq!(response.status(), StatusCode::OK, "{accepted:?}");
        assert_eq!(encoding_of(&response), None, "{accepted:?}");
        assert_eq!(
            response.into_body().collect().await.unwrap().to_bytes(),
            large,
            "{accepted:?}"
        );
    }
}

// AC3

#[tokio::test]
async fn the_router_is_asked_for_identity_whatever_the_client_accepts() {
    let (gateway, router) = gateway_routing_to(json_of(10 * 1024), None).await;

    for accepted in [Some("br"), Some("zstd, br, gzip"), None] {
        let response = send(&gateway, query_accepting(accepted)).await;
        assert_eq!(response.status(), StatusCode::OK, "{accepted:?}");
    }

    let identity = Some(HeaderValue::from_static("identity"));
    assert_eq!(
        router.accepted(),
        [identity.clone(), identity.clone(), identity]
    );
}

#[tokio::test]
async fn a_response_the_router_encoded_itself_is_not_compressed_again() {
    let body = json_of(10 * 1024);
    let (gateway, _router) = gateway_routing_to(body.clone(), Some("gzip")).await;

    let response = send(&gateway, query_accepting(Some("zstd"))).await;

    assert_eq!(encoding_of(&response), Some("gzip"));
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        body
    );
}
