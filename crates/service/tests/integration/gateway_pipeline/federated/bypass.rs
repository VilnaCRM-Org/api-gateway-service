//! The router bypass of the federated routes (Story 8.6 of issue #27), in process, with the
//! production forwarder, a fake router and a fake subgraph upstream on loopback sockets: an
//! operation that the stub subgraph answers alone goes to the upstream the stub is bound to, at the
//! path of its binding and with the headers the router would propagate, and the subgraph's answer
//! reaches the client unchanged; with the bypass off, for a batch and for a binding the snapshot
//! cannot follow, the router answers instead, and a denied operation reaches neither.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::{ACCEPT_ENCODING, AUTHORIZATION};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::post;
use http_body_util::BodyExt as _;
use iam_application::{EndpointDirectory, ParseBudgetSettings, ZoneSource};
use iam_domain::{
    DocumentCache, EndpointConditions, EndpointParts, EndpointSlice, SubgraphBinding, SubgraphPath,
    UpstreamEndpoint, UpstreamId, UpstreamState, WatchTarget,
};
use iam_infrastructure::{DocumentCacheSettings, MokaDocumentCache};
use service::bootstrap::gateway::pipeline::{Pipeline, TYPE_PERMISSION_MISSING};
use service::bootstrap::gateway::upstream::HyperUpstreamForwarder;
use test_support::rng::FakeRng;
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;

use super::{
    Call, Calls, GOOD, Gateway, OTHER, PROBLEM, QUERY, QUERY_HASH, STUB_AND_IAM, USER, bound,
    envelope, fake_router, gateway_with, graphql, persisted, post_json, refusal, send, snapshot,
};

/// The path the stub subgraph is bound at.
const SUBGRAPH_PATH: &str = "/subgraph/graphql";

/// What the fake subgraph answers, with a status the router would not invent.
const SUBGRAPH_BODY: &str = r#"{"data":{"projects":[{"name":"from the subgraph"}]}}"#;

async fn answer(
    State(calls): State<Calls>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    calls.0.lock().unwrap().push(Call {
        peer,
        path: parts.uri.path().to_owned(),
        headers: parts.headers,
        body,
    });
    (
        StatusCode::ACCEPTED,
        [
            ("content-type", "application/json"),
            ("x-answered-by", "stub"),
        ],
        SUBGRAPH_BODY,
    )
        .into_response()
}

/// Serves the fake subgraph at [`SUBGRAPH_PATH`] and returns its address with the calls it records.
async fn fake_subgraph() -> (SocketAddr, Calls) {
    let calls = Calls::default();
    let app = Router::new()
        .route(SUBGRAPH_PATH, post(answer))
        .with_state(calls.clone());
    let listener = bound().await;
    let address = listener.local_addr().unwrap();
    drop(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    }));
    (address, calls)
}

/// The id of the stub upstream: a seeded generator would repeat the id of the router upstream that
/// the snapshot of the federated routes draws first.
const STUB_UPSTREAM: &str = "00000000-0000-0000-0000-0000000000a6";

/// The upstream `stub` of the stub subgraph, whose Service is `stub-service`.
fn stub_upstream(forward_credentials: bool) -> UpstreamState {
    let mut rng = TestRng::from_env();
    let mut stub = UpstreamState::of(
        upstream_forwarding(&mut rng, "stub", "stub", forward_credentials).parts(),
    );
    stub.id = UpstreamId::parse(STUB_UPSTREAM).unwrap();
    stub
}

/// The production forwarder: federated routes go to the router at `router`, and the Service of
/// the stub upstream has its one endpoint at `subgraph`.
fn forwarder(router: SocketAddr, subgraph: SocketAddr) -> Arc<HyperUpstreamForwarder> {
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
            service: "stub-service".to_owned(),
        },
        vec![EndpointSlice {
            name: "slice".to_owned(),
            endpoints: vec![UpstreamEndpoint::new(EndpointParts {
                address: subgraph.ip().to_string(),
                port: subgraph.port(),
                zone: None,
                pod: None,
                conditions: EndpointConditions::healthy(),
            })],
        }],
    );
    Arc::new(
        HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(1)))
            .with_router(Some(router)),
    )
}

/// The upstream the binding of the stub subgraph names.
#[derive(Debug, Clone, Copy)]
enum Bound {
    /// The stub upstream of the snapshot.
    Stub,
    /// An upstream the snapshot does not hold.
    Unknown,
}

/// How the scenario binds the stub subgraph and configures the gateway.
#[derive(Debug, Clone, Copy)]
struct Setup {
    /// Whether the stub upstream gets the caller's credentials.
    forward_credentials: bool,
    /// The upstream the binding names.
    bound: Bound,
    /// `GATEWAY_FEDERATION_BYPASS`.
    bypass: bool,
}

const DEFAULT: Setup = Setup {
    forward_credentials: false,
    bound: Bound::Stub,
    bypass: true,
};

/// The gateway with the fake router and the fake subgraph, the calls of each.
struct Bypassing {
    gateway: Gateway,
    router: Calls,
    subgraph: Calls,
}

async fn bypassing(setup: Setup) -> Bypassing {
    let (router_address, router) = fake_router().await;
    let (subgraph_address, subgraph) = fake_subgraph().await;
    let stub = stub_upstream(setup.forward_credentials);
    let upstream_id = match setup.bound {
        Bound::Stub => stub.id,
        Bound::Unknown => UpstreamId::parse("00000000-0000-0000-0000-0000000000ff").unwrap(),
    };
    let state = snapshot(Some(("a1", STUB_AND_IAM)))
        .with_upstream(stub)
        .with_subgraph_binding(
            "STUB",
            SubgraphBinding {
                upstream_id,
                path: SubgraphPath::new(SUBGRAPH_PATH).unwrap(),
            },
        );
    let cache: Arc<dyn DocumentCache> = Arc::new(MokaDocumentCache::new(DocumentCacheSettings {
        capacity_bytes: 1 << 20,
        time_to_idle: Duration::from_mins(1),
    }));
    let gateway = gateway_with(
        state,
        forwarder(router_address, subgraph_address),
        ParseBudgetSettings::default(),
        cache,
        |pipeline: Pipeline| pipeline.with_federation_bypass(setup.bypass),
    );
    Bypassing {
        gateway,
        router,
        subgraph,
    }
}

/// The request of [`QUERY`] by `GOOD`, accepting brotli.
fn accepting_brotli() -> Request<Body> {
    let mut request = graphql("/graphql", Some(GOOD), QUERY);
    request
        .headers_mut()
        .insert(ACCEPT_ENCODING, "br".parse().unwrap());
    request
}

async fn status_and_body(response: Response) -> (StatusCode, Bytes) {
    let status = response.status();
    (
        status,
        response.into_body().collect().await.unwrap().to_bytes(),
    )
}

// AC1

#[tokio::test]
async fn a_bypassable_operation_reaches_the_bound_subgraph_with_the_propagated_headers_only() {
    let world = bypassing(DEFAULT).await;

    let response = send(&world.gateway, accepting_brotli()).await;

    assert_eq!(response.headers()["x-answered-by"], "stub");
    assert_eq!(
        status_and_body(response).await,
        (
            StatusCode::ACCEPTED,
            Bytes::from_static(SUBGRAPH_BODY.as_bytes())
        )
    );
    assert!(world.router.all().is_empty());
    let seen = world.subgraph.all();
    assert_eq!(seen.len(), 1);
    let call = &seen[0];
    assert_eq!(call.path, SUBGRAPH_PATH);
    assert_eq!(call.body, Bytes::from(envelope(QUERY)));
    assert_eq!(call.headers["x-iam-subject"], USER);
    assert_eq!(call.headers["x-iam-subject-kind"], "user");
    assert_eq!(call.headers["x-iam-session"], "session-1");
    assert_eq!(call.headers["x-iam-policy-version"], "7");
    assert!(call.headers.contains_key("x-request-id"));
    assert_eq!(call.headers[ACCEPT_ENCODING], "identity");
    assert!(!call.headers.contains_key(AUTHORIZATION));
}

#[tokio::test]
async fn a_subgraph_upstream_that_forwards_credentials_receives_the_authorization_header() {
    let world = bypassing(Setup {
        forward_credentials: true,
        ..DEFAULT
    })
    .await;

    let (status, _body) = status_and_body(send(&world.gateway, accepting_brotli()).await).await;

    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(world.router.all().is_empty());
    assert_eq!(
        world.subgraph.all()[0].headers[AUTHORIZATION],
        format!("Bearer {GOOD}")
    );
}

#[tokio::test]
async fn a_persisted_query_reaches_the_subgraph_as_its_resolved_document() {
    let world = bypassing(DEFAULT).await;
    let variables = serde_json::json!({ "first": 2 });

    let response = send(
        &world.gateway,
        post_json("/graphql", GOOD, &persisted(QUERY_HASH, &variables)),
    )
    .await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(world.router.all().is_empty());
    let body: serde_json::Value = serde_json::from_slice(&world.subgraph.all()[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "variables": variables, "query": QUERY })
    );
}

// AC2

#[tokio::test]
async fn with_the_bypass_off_the_same_operation_goes_to_the_router() {
    let world = bypassing(Setup {
        bypass: false,
        ..DEFAULT
    })
    .await;

    let (status, body) = status_and_body(send(&world.gateway, accepting_brotli()).await).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(&body[..], br#"{"data":{"projects":[]}}"#);
    assert!(world.subgraph.all().is_empty());
    let seen = world.router.all();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/graphql");
    assert_eq!(seen[0].headers[ACCEPT_ENCODING], "identity");
}

#[tokio::test]
async fn a_binding_to_an_upstream_the_snapshot_lacks_falls_back_to_the_router() {
    let world = bypassing(Setup {
        bound: Bound::Unknown,
        ..DEFAULT
    })
    .await;

    let (status, _body) = status_and_body(send(&world.gateway, accepting_brotli()).await).await;

    assert_eq!(status, StatusCode::OK);
    assert!(world.subgraph.all().is_empty());
    assert_eq!(world.router.all().len(), 1);
}

#[tokio::test]
async fn a_batch_of_bypassable_operations_goes_to_the_router() {
    let world = bypassing(DEFAULT).await;
    let batch = serde_json::json!([{ "query": QUERY }, { "query": "{ projects { id } }" }]);

    let response = send(&world.gateway, post_json("/graphql", GOOD, &batch)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(world.subgraph.all().is_empty());
    assert_eq!(world.router.all().len(), 1);
}

// AC3

#[tokio::test]
async fn a_denied_bypassable_operation_is_403_and_reaches_neither_upstream() {
    let world = bypassing(DEFAULT).await;

    let refused =
        refusal(send(&world.gateway, graphql("/graphql", Some(OTHER), QUERY)).await).await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_PERMISSION_MISSING.to_owned()
        )
    );
    assert!(world.router.all().is_empty());
    assert!(world.subgraph.all().is_empty());
}
