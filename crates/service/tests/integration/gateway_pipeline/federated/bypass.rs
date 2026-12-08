//! The router bypass of the federated routes (Story 8.6 of issue #27), in process, with the
//! production forwarder, a fake router and a fake subgraph upstream on loopback sockets: an
//! operation that the stub subgraph answers alone goes to the upstream the stub is bound to, at the
//! path of its binding and with the headers the router would propagate, and the subgraph's answer
//! reaches the client unchanged; with the bypass off, for a batch, for a binding the snapshot
//! cannot follow and for variable values the router would refuse, the router answers instead, and a
//! denied operation reaches neither.

use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::{ACCEPT_ENCODING, AUTHORIZATION};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::post;
use http_body_util::BodyExt as _;
use iam_application::{
    AccessLogCounters, AccessRecordBuilder, AccessRecorder, EndpointDirectory, ParseBudgetSettings,
    ZoneSource, access_log_channel,
};
use iam_domain::{
    DocumentCache, EndpointConditions, EndpointParts, EndpointSlice, SampleRate, SubgraphBinding,
    SubgraphPath, UpstreamEndpoint, UpstreamId, UpstreamState, WatchTarget,
};
use iam_infrastructure::{DocumentCacheSettings, MokaDocumentCache};
use service::bootstrap::gateway::pipeline::{Pipeline, PipelineAccessLog, TYPE_PERMISSION_MISSING};
use service::bootstrap::gateway::upstream::HyperUpstreamForwarder;
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::rng::FakeRng;
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;

use super::{
    Call, Calls, GOOD, Gateway, NOW, OTHER, PROBLEM, QUERY, QUERY_HASH, STUB_AND_IAM, USER, at,
    bound, envelope, fake_router, gateway_with, graphql, persisted, post_json, refusal, send,
    snapshot_forwarding, with_client_length,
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
        version: parts.version,
        path: parts.uri.path().to_owned(),
        headers: parts.headers,
        body: body.clone(),
    });
    if contains(&body, b"\"fail\"") {
        return failing_answer();
    }
    if contains(&body, b"\"big\"") {
        return (
            StatusCode::OK,
            [("content-type", "application/json")],
            big_answer(),
        )
            .into_response();
    }
    if contains(&body, b"\"stall\"") {
        let silence = futures_util::stream::pending::<Result<Bytes, std::convert::Infallible>>();
        return (
            StatusCode::OK,
            [("content-type", "application/json")],
            Body::from_stream(silence),
        )
            .into_response();
    }
    if contains(&body, b"\"html\"") {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [("content-type", "text/html")],
            "<h1>stack trace of the subgraph</h1>",
        )
            .into_response();
    }
    (
        StatusCode::ACCEPTED,
        [
            ("content-type", "application/json"),
            ("x-answered-by", "stub"),
            ("set-cookie", "subgraph_session=leaked; Path=/"),
            ("cache-control", "public, max-age=600"),
        ],
        SUBGRAPH_BODY,
    )
        .into_response()
}

/// A successful answer of 100 KiB, above the 64 KiB request body limit of the route.
fn big_answer() -> String {
    format!(
        r#"{{"data":{{"projects":[{{"name":"{}"}}]}}}}"#,
        "x".repeat(100 * 1_024)
    )
}

/// Whether `needle` occurs in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The answer of the subgraph to a request whose variables name `fail`: an error whose message
/// the router would mask.
fn failing_answer() -> Response {
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        serde_json::json!({
            "data": { "projects": null },
            "errors": [{
                "message": "The project report is unavailable.",
                "path": ["projects"],
                "locations": [{ "line": 1, "column": 3 }],
                "extensions": { "code": "REPORT_UNAVAILABLE" }
            }]
        })
        .to_string(),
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

/// The upstream `stub` of the catalogue service `service`, whose Service is `stub-service`.
fn stub_upstream(forward_credentials: bool, service: &str) -> UpstreamState {
    let mut rng = TestRng::from_env();
    let mut stub = UpstreamState::of(
        upstream_forwarding(&mut rng, "stub", service, forward_credentials).parts(),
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
    /// The stub upstream after an edit moved it to the catalogue service `billing`.
    OtherService,
}

/// Which upstreams have `forwardCredentials`.
#[derive(Debug, Clone, Copy)]
struct Credentials {
    /// The router upstream of the federated routes.
    router: bool,
    /// The stub upstream the subgraph is bound to.
    subgraph: bool,
}

/// How the scenario binds the stub subgraph and configures the gateway.
#[derive(Debug, Clone, Copy)]
struct Setup {
    /// Who gets the caller's credentials.
    credentials: Credentials,
    /// The upstream the binding names.
    bound: Bound,
    /// `GATEWAY_FEDERATION_BYPASS`.
    bypass: bool,
    /// The supergraph of the snapshot.
    supergraph: &'static str,
}

const DEFAULT: Setup = Setup {
    credentials: Credentials {
        router: true,
        subgraph: false,
    },
    bound: Bound::Stub,
    bypass: true,
    supergraph: STUB_AND_IAM,
};

/// The golden supergraph with the arguments `first: Int` and `after: ID` on `Query.projects`.
static WITH_ARGUMENTS: LazyLock<String> = LazyLock::new(|| {
    STUB_AND_IAM.replace(
        "projects: [Project!]!",
        "projects(first: Int, after: ID): [Project!]!",
    )
});

/// The gateway with the fake router and the fake subgraph, the calls of each.
struct Bypassing {
    gateway: Gateway,
    router: Calls,
    subgraph: Calls,
}

async fn bypassing(setup: Setup) -> Bypassing {
    bypassing_with(setup, |pipeline| pipeline).await
}

/// [`bypassing`] with the pipeline changed further by `configure`.
async fn bypassing_with(setup: Setup, configure: impl FnOnce(Pipeline) -> Pipeline) -> Bypassing {
    let (router_address, router) = fake_router().await;
    let (subgraph_address, subgraph) = fake_subgraph().await;
    let service = match setup.bound {
        Bound::Stub | Bound::Unknown => "stub",
        Bound::OtherService => "billing",
    };
    let stub = stub_upstream(setup.credentials.subgraph, service);
    let upstream_id = match setup.bound {
        Bound::Stub | Bound::OtherService => stub.id,
        Bound::Unknown => UpstreamId::parse("00000000-0000-0000-0000-0000000000ff").unwrap(),
    };
    let state = snapshot_forwarding(Some(("a1", setup.supergraph)), setup.credentials.router)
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
        |pipeline: Pipeline| configure(pipeline.with_federation_bypass(setup.bypass)),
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

    assert_eq!(response.headers()["content-type"], "application/json");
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
async fn the_authorization_header_reaches_the_subgraph_only_when_both_upstreams_forward_credentials()
 {
    for (router_credentials, forward_credentials) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let world = bypassing(Setup {
            credentials: Credentials {
                router: router_credentials,
                subgraph: forward_credentials,
            },
            ..DEFAULT
        })
        .await;

        let (status, _body) = status_and_body(send(&world.gateway, accepting_brotli()).await).await;

        let label = format!("router {router_credentials}, subgraph {forward_credentials}");
        assert_eq!(status, StatusCode::ACCEPTED, "{label}");
        assert!(world.router.all().is_empty(), "{label}");
        let headers = &world.subgraph.all()[0].headers;
        if router_credentials && forward_credentials {
            assert_eq!(headers[AUTHORIZATION], format!("Bearer {GOOD}"), "{label}");
        } else {
            assert!(!headers.contains_key(AUTHORIZATION), "{label}");
        }
    }
}

/// The request of [`QUERY`] by `GOOD` with the auth cookie, another cookie, a custom header and
/// headers that the router does not propagate.
fn with_cookies_and_custom_headers() -> Request<Body> {
    let mut request = accepting_brotli();
    let headers = request.headers_mut();
    headers.insert("cookie", "__Host-auth_token=x; a=b".parse().unwrap());
    headers.insert("x-custom", "1".parse().unwrap());
    headers.insert(
        "traceparent",
        "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"
            .parse()
            .unwrap(),
    );
    headers.insert("user-agent", "probe/1".parse().unwrap());
    headers.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
    request
}

#[tokio::test]
async fn cookies_and_custom_headers_never_reach_the_subgraph_whatever_its_credentials_flag() {
    for forward_credentials in [true, false] {
        let world = bypassing(Setup {
            credentials: Credentials {
                router: true,
                subgraph: forward_credentials,
            },
            ..DEFAULT
        })
        .await;

        let response = send(&world.gateway, with_cookies_and_custom_headers()).await;

        assert_eq!(
            response.status(),
            StatusCode::ACCEPTED,
            "{forward_credentials}"
        );
        let seen = world.subgraph.all();
        let headers = &seen[0].headers;
        let mut names: Vec<&str> = headers.keys().map(axum::http::HeaderName::as_str).collect();
        names.sort_unstable();
        let mut expected = vec![
            "accept-encoding",
            "content-length",
            "content-type",
            "host",
            "x-iam-policy-version",
            "x-iam-session",
            "x-iam-subject",
            "x-iam-subject-kind",
            "x-request-id",
        ];
        if forward_credentials {
            expected.push("authorization");
            expected.sort_unstable();
        }
        assert_eq!(names, expected, "forwardCredentials {forward_credentials}");
    }
}

#[tokio::test]
async fn the_subgraph_answer_reaches_the_client_with_its_status_and_body_headers_only() {
    let world = bypassing(DEFAULT).await;

    let response = send(&world.gateway, accepting_brotli()).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let mut names: Vec<&str> = response
        .headers()
        .keys()
        .map(axum::http::HeaderName::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "content-length",
            "content-type",
            "vary",
            "x-iam-policy-version",
            "x-request-id"
        ]
    );
    assert!(world.router.all().is_empty());
}

#[tokio::test]
async fn a_bypass_answer_below_the_compression_threshold_varies_on_accept_encoding_as_the_router_answer_does()
 {
    let world = bypassing(DEFAULT).await;

    let response = send(&world.gateway, accepting_brotli()).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(!response.headers().contains_key("content-encoding"));
    let vary: Vec<_> = response.headers().get_all("vary").iter().collect();
    assert_eq!(vary, ["accept-encoding"]);
    assert_eq!(world.subgraph.all().len(), 1);
}

#[tokio::test]
async fn a_compressed_bypass_answer_keeps_the_coding_and_vary_of_the_edge_but_no_cookie() {
    let world = bypassing_with(DEFAULT, |pipeline| pipeline.with_compression(1)).await;

    let response = send(&world.gateway, accepting_brotli()).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()["content-encoding"], "br");
    assert_eq!(response.headers()["vary"], "accept-encoding");
    assert!(!response.headers().contains_key("set-cookie"));
    assert!(!response.headers().contains_key("x-answered-by"));
    assert!(!response.headers().contains_key("cache-control"));
    assert!(world.router.all().is_empty());
    assert_eq!(world.subgraph.all().len(), 1);
}

#[tokio::test]
async fn the_access_record_of_a_bypassed_request_names_the_upstream_that_answered_and_the_subgraph()
{
    let (channel, receiver) = access_log_channel(8, Arc::new(AccessLogCounters::new()));
    let recorder = AccessRecorder::new(
        AccessRecordBuilder::new(Arc::new(FakeRng::seeded(1)), SampleRate::ALL),
        channel,
    );
    let log = Arc::new(PipelineAccessLog::new(
        Arc::new(recorder),
        Arc::new(FixedClock::at(at(NOW))),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    ));
    let world = bypassing_with(DEFAULT, move |pipeline| pipeline.with_access_log(log)).await;

    let response = send(&world.gateway, accepting_brotli()).await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let record = receiver.try_next().unwrap().record;
    assert_eq!(record.upstream.as_deref(), Some("stub"));
    assert_eq!(record.subgraph.as_deref(), Some("stub"));
    assert_eq!(record.route_template.as_deref(), Some("/graphql"));
}

#[tokio::test]
async fn a_persisted_query_reaches_the_subgraph_as_its_resolved_document() {
    let world = bypassing(DEFAULT).await;
    let variables = serde_json::json!({});

    let response = send(
        &world.gateway,
        with_client_length(post_json(
            "/graphql",
            GOOD,
            &persisted(QUERY_HASH, &variables),
        )),
    )
    .await;

    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(world.router.all().is_empty());
    let call = &world.subgraph.all()[0];
    let body: serde_json::Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "variables": variables, "query": QUERY })
    );
    assert_eq!(
        call.headers["content-length"],
        call.body.len().to_string().as_str()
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

#[tokio::test]
async fn a_batch_of_one_bypassable_operation_goes_to_the_router() {
    let world = bypassing(DEFAULT).await;
    let batch = serde_json::json!([{ "query": QUERY }]);

    let response = send(&world.gateway, post_json("/graphql", GOOD, &batch)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(world.subgraph.all().is_empty());
    assert_eq!(world.router.all().len(), 1);
}

/// QA-2 (FR-26): operations of the stub alone that the router's validation refuses, so the
/// bypass would answer them differently than the router.
const INVALID_FOR_THE_ROUTER: [&str; 4] = [
    "{ projects(first: 1) { id } }",
    "query($first: Int) { projects { id } }",
    "{ projects { id } } fragment Unused on Project { name }",
    "{ projects { x: id x: name } }",
];

#[tokio::test]
async fn an_operation_the_router_would_refuse_as_invalid_goes_to_the_router() {
    for query in INVALID_FOR_THE_ROUTER {
        let world = bypassing(DEFAULT).await;

        let response = send(&world.gateway, graphql("/graphql", Some(GOOD), query)).await;

        assert_eq!(response.status(), StatusCode::OK, "{query}");
        assert!(world.subgraph.all().is_empty(), "{query}");
        assert_eq!(world.router.all().len(), 1, "{query}");
    }
}

/// QA-3 (FR-26): variable values that the router refuses with `BAD_USER_INPUT` and no data, and
/// variables it may read otherwise than the subgraph, on `projects(first: Int, after: ID)`.
fn refused_variables() -> [(&'static str, serde_json::Value); 11] {
    const FIRST: &str = "query Q($n: Int) { projects(first: $n) { id } }";
    const REQUIRED: &str = "query Q($n: Int!) { projects(first: $n) { id } }";
    const AFTER: &str = "query Q($a: ID) { projects(after: $a) { id } }";
    const IN_FRAGMENT: &str = "query Q($n: Int) { ... { projects(first: $n) { id } } }";
    [
        (FIRST, serde_json::json!({ "n": "abc" })),
        (FIRST, serde_json::json!({ "n": 1.5 })),
        (FIRST, serde_json::json!({ "n": 3_000_000_000_i64 })),
        (FIRST, serde_json::json!({ "n": { "a": 1 } })),
        (FIRST, serde_json::json!({ "n": [1] })),
        (AFTER, serde_json::json!({ "a": true })),
        (REQUIRED, serde_json::json!({})),
        (REQUIRED, serde_json::json!({ "n": null })),
        (IN_FRAGMENT, serde_json::json!({ "n": "abc" })),
        (FIRST, serde_json::json!({ "n": 1, "m": 2 })),
        (FIRST, serde_json::Value::Null),
    ]
}

#[tokio::test]
async fn a_variable_value_the_router_would_refuse_goes_to_the_router() {
    for (query, variables) in refused_variables() {
        let world = bypassing(Setup {
            supergraph: &WITH_ARGUMENTS,
            ..DEFAULT
        })
        .await;
        let body = serde_json::json!({ "query": query, "variables": variables });

        let response = send(&world.gateway, post_json("/graphql", GOOD, &body)).await;

        assert_eq!(response.status(), StatusCode::OK, "{body}");
        assert!(world.subgraph.all().is_empty(), "{body}");
        assert_eq!(world.router.all().len(), 1, "{body}");
    }
}

#[tokio::test]
async fn variable_values_that_coerce_to_their_declared_types_still_bypass_the_router() {
    const FIRST: &str = "query Q($n: Int) { projects(first: $n) { id } }";
    let accepted = [
        (FIRST, serde_json::json!({ "n": 2 })),
        (FIRST, serde_json::json!({ "n": null })),
        (FIRST, serde_json::json!({})),
        (
            "query Q($n: Int!, $a: ID) { projects(first: $n, after: $a) { id } }",
            serde_json::json!({ "n": 2, "a": 7 }),
        ),
        (
            "query Q($n: Int) { ... { projects(first: $n) { id } } }",
            serde_json::json!({ "n": 2 }),
        ),
    ];
    for (query, variables) in accepted {
        let world = bypassing(Setup {
            supergraph: &WITH_ARGUMENTS,
            ..DEFAULT
        })
        .await;
        let body = serde_json::json!({ "query": query, "variables": variables });

        let response = send(&world.gateway, post_json("/graphql", GOOD, &body)).await;

        assert_eq!(response.status(), StatusCode::ACCEPTED, "{body}");
        assert!(world.router.all().is_empty(), "{body}");
        assert_eq!(world.subgraph.all().len(), 1, "{body}");
    }
}

#[tokio::test]
async fn a_bound_upstream_moved_to_another_catalogue_service_falls_back_to_the_router() {
    let world = bypassing(Setup {
        bound: Bound::OtherService,
        ..DEFAULT
    })
    .await;

    let (status, _body) = status_and_body(send(&world.gateway, accepting_brotli()).await).await;

    assert_eq!(status, StatusCode::OK);
    assert!(world.subgraph.all().is_empty());
    assert_eq!(world.router.all().len(), 1);
}

/// `POST /graphql` of [`QUERY`] by `GOOD` as the operation named `flag`, which the fake subgraph
/// answers with an error or with HTML.
fn flagged(flag: &str) -> Request<Body> {
    post_json(
        "/graphql",
        GOOD,
        &serde_json::json!({
            "query": format!("query {flag} {{ projects {{ name }} }}"),
            "operationName": flag,
        }),
    )
}

#[tokio::test]
async fn a_subgraph_error_message_is_masked_as_the_router_masks_it() {
    let world = bypassing(DEFAULT).await;

    let response = send(&world.gateway, flagged("fail")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let length: usize = response.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let (_status, body) = status_and_body(response).await;
    assert_eq!(length, body.len());
    let document: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        document,
        serde_json::json!({
            "data": { "projects": null },
            "errors": [{
                "message": "Unexpected error",
                "path": ["projects"],
                "locations": [{ "line": 1, "column": 3 }],
                "extensions": { "code": "REPORT_UNAVAILABLE", "service": "stub" }
            }]
        })
    );
    assert!(world.router.all().is_empty());
}

#[tokio::test]
async fn a_subgraph_answer_that_is_not_json_is_502_and_never_reaches_the_client() {
    let world = bypassing(DEFAULT).await;

    let response = send(&world.gateway, flagged("html")).await;

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let (_status, body) = status_and_body(response).await;
    assert!(!String::from_utf8_lossy(&body).contains("stack trace"));
}

#[tokio::test]
async fn a_successful_subgraph_answer_above_the_request_body_limit_is_relayed_byte_for_byte() {
    let world = bypassing(DEFAULT).await;

    let response = send(&world.gateway, flagged("big")).await;

    assert_eq!(
        status_and_body(response).await,
        (StatusCode::OK, Bytes::from(big_answer()))
    );
    assert!(world.router.all().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_subgraph_that_stalls_its_body_is_cut_off_by_the_relay_deadline_with_502() {
    let world = bypassing(DEFAULT).await;
    let started = tokio::time::Instant::now();

    let response = send(&world.gateway, flagged("stall")).await;

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(started.elapsed().as_secs(), 30);
    assert!(world.router.all().is_empty());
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
