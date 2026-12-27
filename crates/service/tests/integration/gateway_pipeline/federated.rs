//! The federated route of the pipeline (Story 5.4 of issue #27, ADR 0034) in process, with the
//! production [`HyperUpstreamForwarder`] and a fake router on a loopback socket: a request is
//! authenticated, limited and decided against the snapshot supergraph before the router is called,
//! and an allowed one reaches the router with its original body, the principal headers and the
//! `Authorization` header, over a connection that later requests reuse.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, UPGRADE};
use axum::http::{HeaderMap, Request, StatusCode, Version};
use axum::response::{IntoResponse as _, Response};
use axum::routing::post;
use http_body_util::BodyExt as _;
use iam_application::{
    EndpointDirectory, FederatedPlanCache, FederatedRequestAuthorizer, FreshnessState,
    GraphQlRequestAnalyzer, ParseBudgetSettings, RequestAuthorizer, ZoneSource,
};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AccessTokenVerifier, AnalyzedDocument, AssignmentScope, AssignmentState, BootClock as _,
    BootInstant, CatalogueEntryState, ChunkId, CompiledRoleSet, DocumentCache, DocumentHash,
    DocumentKey, FreshnessRule, GrantStatus, HttpMethod, PermissionGrant, PolicyVersion,
    PolicyView, PublishedSupergraph, RevocationView, RoleId, RouteFlag, RouteFlags, RouteState,
    ServiceName, SessionId, SubjectRef, TokenMemo, TokenRepository, UpstreamState, WatchTarget,
};
use iam_infrastructure::{
    CachingTokenRepository, DocumentCacheSettings, MokaDocumentCache, MokaTokenMemo,
    SnapshotRevocationView, TokenMemoSettings,
};
use service::bootstrap::gateway::federated_plan_cache::MokaFederatedPlanCache;
use service::bootstrap::gateway::federated_plan_cache::precompute::{
    PlanPrecompute, Refresh, Summary,
};
use service::bootstrap::gateway::pipeline::{
    Forwarder, Pipeline, TYPE_PERMISSION_MISSING, TYPE_UNKNOWN_OPERATION, TYPE_UNKNOWN_SERVICE,
    UnauditedCommands, router,
};
use service::bootstrap::gateway::streams::{StreamSettings, Streams};
use service::bootstrap::gateway::upstream::{HyperUpstreamForwarder, RouterTransport};
use shared_domain::{Clock, CommandBus, Uuid};
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::id::SequenceUuidGenerator;
use test_support::rng::FakeRng;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt as _;

use super::{GOOD, HARD_BOUND, HOST, NOW, OTHER, REVOKED, ROLE, USER, at, verifier};

mod bypass;
mod compression;
mod transport;

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../../../authorization/iam/domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

/// A supergraph with a subscription root.
const EVERY_KIND: &str = include_str!(
    "../../../../authorization/iam/domain/src/federation/supergraph/fixtures/every-kind.graphql.txt"
);

/// The body limit of the federated routes: 64 KiB.
const LIMIT: i64 = 65_536;

/// The query that `USER` may send: the stub's root field and a stub field below it.
const QUERY: &str = "{ projects { name } }";

/// The sha256 of [`QUERY`], under which it is a trusted document of the snapshot.
const QUERY_HASH: &str = "cd6a30294c5d107c0c8bd37fab041ef859351496f25b2717b36a10ddc61a7b35";

/// What the fake router saw of one request.
#[derive(Debug, Clone)]
struct Call {
    peer: SocketAddr,
    version: Version,
    path: String,
    headers: HeaderMap,
    body: Bytes,
}

/// The requests the fake router received, in order.
#[derive(Debug, Clone, Default)]
struct Calls(Arc<Mutex<Vec<Call>>>);

impl Calls {
    fn all(&self) -> Vec<Call> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn record(
    State(calls): State<Calls>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    calls
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Call {
            peer,
            version: parts.version,
            path: parts.uri.path().to_owned(),
            headers: parts.headers,
            body,
        });
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        r#"{"data":{"projects":[]}}"#,
    )
        .into_response()
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake router on a free loopback port"
)]
async fn bound() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

/// Serves the fake router and returns its address with the calls it records.
async fn fake_router() -> (SocketAddr, Calls) {
    let calls = Calls::default();
    let app = Router::new()
        .route("/graphql", post(record))
        .route("/trusted/graphql", post(record))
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

/// The route draft `POST {path}` of the service `federation` on `upstream`, flagged `flags`.
fn federated_route(
    rng: &mut TestRng,
    path: &str,
    upstream: &UpstreamState,
    flags: RouteFlags,
) -> RouteState {
    let mut draft = route_draft(HOST, path, &[HttpMethod::Post], "federation", upstream.id);
    draft.flags = flags
        .with(RouteFlag::Graphql, true)
        .with(RouteFlag::Federated, true);
    draft.body_limit = LIMIT;
    RouteState::of(route(rng, &draft).parts())
}

/// The catalogue of the stub service: the fields the scenarios select.
fn stub_catalogue() -> Vec<CatalogueEntryState> {
    let field = |key: &str, return_type: &str| CatalogueEntryState {
        key: key.to_owned(),
        sensitive: false,
        audit_always: false,
        return_type: Some(return_type.to_owned()),
        possible_types: Vec::new(),
    };
    vec![
        field("gql:stub:Query.projects", "Project"),
        field("gql:stub:Project.id", "ID"),
        field("gql:stub:Project.name", "String"),
        field("gql:stub:Subscription.projectChanged", "Project"),
    ]
}

/// The snapshot of the federated routes `POST /graphql`, `POST /anon/graphql` (also flagged
/// `anonymous`), `POST /stream/graphql` (also flagged `streaming`) and `POST /trusted/graphql`
/// (also flagged `trustedDocumentsOnly`) on the upstream `router`, which forwards credentials, with
/// the supergraph `supergraph` when there is one and [`QUERY`] registered as a trusted document.
/// `USER` holds `gql:stub:*`; the session `session-revoked` is revoked.
fn snapshot(supergraph: Option<(&str, &str)>) -> GatewaySnapshot {
    snapshot_forwarding(supergraph, true)
}

/// [`snapshot`] whose upstream `router` forwards credentials only when `router_credentials` is
/// true.
fn snapshot_forwarding(
    supergraph: Option<(&str, &str)>,
    router_credentials: bool,
) -> GatewaySnapshot {
    let mut rng = TestRng::from_env();
    let sidecar = UpstreamState::of(
        upstream_forwarding(&mut rng, "router", "federation", router_credentials).parts(),
    );
    let none = RouteFlags::default();
    let routes = [
        federated_route(&mut rng, "/graphql", &sidecar, none),
        federated_route(
            &mut rng,
            "/anon/graphql",
            &sidecar,
            none.with(RouteFlag::Anonymous, true),
        ),
        federated_route(
            &mut rng,
            "/stream/graphql",
            &sidecar,
            none.with(RouteFlag::Streaming, true),
        ),
        federated_route(
            &mut rng,
            "/trusted/graphql",
            &sidecar,
            none.with(RouteFlag::TrustedDocumentsOnly, true),
        ),
    ];
    let role = RoleId::parse(ROLE).unwrap();
    let granted = CompiledRoleSet::compile([(
        PermissionGrant::parse("gql:stub:*").unwrap(),
        GrantStatus::Active,
    )]);
    let mut snapshot = GatewaySnapshot::at(PolicyVersion::new(7).unwrap())
        .with_upstream(sidecar)
        .with_catalogue(ServiceName::new("stub").unwrap(), stub_catalogue())
        .with_assignments(
            SubjectRef::user(Uuid::parse(USER).unwrap()),
            vec![AssignmentState {
                role,
                scope: AssignmentScope::Global,
                expires_at_micros: None,
            }],
        )
        .with_role_set(role, granted)
        .with_revoked_session(SessionId::new("session-revoked").unwrap())
        .with_trusted_document(DocumentHash::new(QUERY_HASH).unwrap(), QUERY);
    for state in routes {
        snapshot = snapshot.with_route(state);
    }
    match supergraph {
        Some((hash, text)) => snapshot.with_supergraph(PublishedSupergraph {
            hash: ChunkId::new(hash).unwrap(),
            text: Arc::from(text),
        }),
        None => snapshot,
    }
}

/// The production forwarder: no upstream has an endpoint, and federated routes go to the router
/// at `router` when there is one.
fn forwarder(router: Option<SocketAddr>) -> Arc<HyperUpstreamForwarder> {
    forwarder_over(router, RouterTransport::default())
}

/// [`forwarder`] speaking `transport` to the router (Story 9.2 of issue #27).
fn forwarder_over(
    router: Option<SocketAddr>,
    transport: RouterTransport,
) -> Arc<HyperUpstreamForwarder> {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "platform".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    Arc::new(
        HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(1)))
            .with_router(router)
            .with_router_transport(transport),
    )
}

/// The gateway under test with the boot clock its freshness runs on, the published snapshot and
/// the authorizer of its federated routes.
struct Gateway {
    router: Router,
    boot: Arc<FakeBootClock>,
    view: Arc<dyn PolicyView>,
    federated: Arc<FederatedRequestAuthorizer>,
}

/// The tokens of the gateway: the verifier double of the pipeline tests over `policy`.
fn tokens(policy: &Arc<dyn PolicyView>, clock: &Arc<dyn Clock>) -> Arc<CachingTokenRepository> {
    let verifier: Arc<dyn AccessTokenVerifier> = Arc::new(verifier());
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 1_000,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(policy)));
    Arc::new(CachingTokenRepository::new(verifier, memo, revocations))
}

/// The pipeline over `state` that forwards through `forwarder`, with the parse budget `budget`.
fn gateway_over(
    state: GatewaySnapshot,
    forwarder: Arc<Forwarder>,
    budget: ParseBudgetSettings,
) -> Gateway {
    let cache: Arc<dyn DocumentCache> = Arc::new(MokaDocumentCache::new(DocumentCacheSettings {
        capacity_bytes: 1 << 20,
        time_to_idle: Duration::from_mins(1),
    }));
    gateway_with(state, forwarder, budget, cache, |pipeline| pipeline)
}

/// [`gateway_over`] analysing through `cache`, with the pipeline changed by `configure`: to keep
/// the plans of federated operations, or to turn the router bypass off.
fn gateway_with(
    state: GatewaySnapshot,
    forwarder: Arc<Forwarder>,
    budget: ParseBudgetSettings,
    cache: Arc<dyn DocumentCache>,
    configure: impl FnOnce(Pipeline) -> Pipeline,
) -> Gateway {
    let view = Arc::new(CountingPolicyView::serving(state));
    let boot = Arc::new(FakeBootClock::starting_at(BootInstant::from_elapsed(
        Duration::from_secs(100),
    )));
    let freshness = Arc::new(FreshnessState::new(
        FreshnessRule::new(HARD_BOUND, Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&boot),
    ));
    freshness.attach(
        FreshnessProof {
            taken_at: boot.now(),
            watermark: 1,
        },
        PolicyVersion::new(7).unwrap(),
    );
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(at(NOW)));
    let policy: Arc<dyn PolicyView> = view;
    let published = Arc::clone(&policy);
    let tokens = tokens(&policy, &clock);
    let token_port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&tokens);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let authorizer = RequestAuthorizer::new(
        token_port,
        Arc::clone(&clock),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        commands,
    )
    .with_graphql(Arc::new(GraphQlRequestAnalyzer::new(cache, budget)));
    let streams = Streams::new(
        StreamSettings {
            idle_timeout: Duration::from_mins(5),
            per_subject: 8,
        },
        Arc::clone(&clock),
    );
    let pipeline = configure(
        Pipeline::new(policy, freshness, tokens, Arc::new(authorizer), forwarder)
            .with_streams(streams),
    );
    Gateway {
        federated: pipeline.federated_authorizer(),
        router: router(pipeline),
        boot,
        view: published,
    }
}

/// The gateway over the golden supergraph, forwarding to the fake router.
async fn routed() -> (Gateway, Calls) {
    let (address, calls) = fake_router().await;
    let gateway = gateway_over(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder(Some(address)),
        ParseBudgetSettings::default(),
    );
    (gateway, calls)
}

fn envelope(document: &str) -> String {
    serde_json::json!({ "query": document }).to_string()
}

/// `POST {path}` with the envelope of `document` and the bearer `token`, when there is one.
fn graphql(path: &str, token: Option<&str>, document: &str) -> Request<Body> {
    let mut builder = Request::post(path)
        .header("host", HOST)
        .header(CONTENT_TYPE, "application/json")
        .header("x-iam-subject", "spoofed");
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::from(envelope(document))).unwrap()
}

async fn send(gateway: &Gateway, request: Request<Body>) -> Response {
    gateway.router.clone().oneshot(request).await.unwrap()
}

/// The status, the content type and the problem `type` of a refusal.
async fn refusal(response: Response) -> (StatusCode, String, String) {
    let status = response.status();
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let document: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let kind = document["type"].as_str().unwrap_or_default().to_owned();
    (status, content_type, kind)
}

const PROBLEM: &str = "application/problem+json";

// AC1, AC2

#[tokio::test]
async fn a_request_without_a_token_or_with_a_revoked_session_is_401_and_never_reaches_the_router() {
    let (gateway, calls) = routed().await;

    for token in [None, Some(REVOKED)] {
        let (status, content_type, _kind) =
            refusal(send(&gateway, graphql("/graphql", token, QUERY)).await).await;

        assert_eq!(status, StatusCode::UNAUTHORIZED, "{token:?}");
        assert_eq!(content_type, PROBLEM);
    }
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn the_anonymous_flag_does_not_lift_authentication_on_a_federated_route() {
    let (gateway, calls) = routed().await;

    let (status, _content_type, _kind) =
        refusal(send(&gateway, graphql("/anon/graphql", None, QUERY)).await).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(calls.all().is_empty());
}

// AC3

#[tokio::test]
async fn a_denied_operation_is_403_permission_missing_and_never_reaches_the_router() {
    let (gateway, calls) = routed().await;

    let refused = refusal(send(&gateway, graphql("/graphql", Some(OTHER), QUERY)).await).await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_PERMISSION_MISSING.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn allowed_requests_reach_the_router_with_their_body_and_identity_over_one_reused_connection()
{
    let (gateway, calls) = routed().await;

    for _ in 0..3 {
        let response = send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], br#"{"data":{"projects":[]}}"#);
    }

    let seen = calls.all();
    assert_eq!(seen.len(), 3);
    let first = &seen[0];
    assert_eq!(first.path, "/graphql");
    assert_eq!(first.body, Bytes::from(envelope(QUERY)));
    assert_eq!(first.headers["x-iam-subject"], USER);
    assert_eq!(first.headers["x-iam-subject-kind"], "user");
    assert_eq!(first.headers["x-iam-session"], "session-1");
    assert_eq!(first.headers["x-iam-policy-version"], "7");
    assert_eq!(first.headers[AUTHORIZATION], format!("Bearer {GOOD}"));
    assert!(
        seen.iter().all(|call| call.peer == first.peer),
        "every request reuses the first pooled connection: {:?}",
        seen.iter().map(|call| call.peer).collect::<Vec<_>>()
    );
}

// AC4

#[tokio::test]
async fn a_snapshot_without_a_supergraph_is_403_unknown_service() {
    let (address, calls) = fake_router().await;
    let gateway = gateway_over(
        snapshot(None),
        forwarder(Some(address)),
        ParseBudgetSettings::default(),
    );

    let refused = refusal(send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await).await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_UNKNOWN_SERVICE.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_stale_snapshot_is_503_iam_stale() {
    let (gateway, calls) = routed().await;
    gateway.boot.advance(HARD_BOUND + Duration::from_secs(1));

    let (status, content_type, kind) =
        refusal(send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(content_type, PROBLEM);
    assert_eq!(kind, "/problems/iam_stale");
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_body_above_the_route_limit_is_413() {
    let (gateway, calls) = routed().await;
    let padding = " ".repeat(usize::try_from(LIMIT).unwrap());

    let (status, content_type, _kind) = refusal(
        send(
            &gateway,
            graphql("/graphql", Some(GOOD), &format!("{QUERY}{padding}")),
        )
        .await,
    )
    .await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(content_type, PROBLEM);
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_subject_over_its_parse_budget_is_429_with_retry_after() {
    let (address, calls) = fake_router().await;
    let gateway = gateway_over(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder(Some(address)),
        ParseBudgetSettings {
            misses_per_second: 1,
            bytes_per_second: 1_048_576,
        },
    );

    let first = send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await;
    let over = send(
        &gateway,
        graphql("/graphql", Some(GOOD), "{ projects { id } }"),
    )
    .await;

    assert_eq!(first.status(), StatusCode::OK);
    assert!(over.headers().contains_key("retry-after"));
    let (status, content_type, _kind) = refusal(over).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(content_type, PROBLEM);
    assert_eq!(calls.all().len(), 1);
}

#[tokio::test]
async fn without_a_router_an_allowed_request_is_502() {
    let gateway = gateway_over(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder(None),
        ParseBudgetSettings::default(),
    );

    let (status, content_type, _kind) =
        refusal(send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(content_type, PROBLEM);
}

// Federated subscriptions are refused (audit finding 4 of Story 5.3)

#[tokio::test]
async fn a_subscription_is_403_unknown_operation_even_when_the_supergraph_defines_it() {
    let (address, calls) = fake_router().await;
    let gateway = gateway_over(
        snapshot(Some(("e5", EVERY_KIND))),
        forwarder(Some(address)),
        ParseBudgetSettings::default(),
    );

    let refused = refusal(
        send(
            &gateway,
            graphql(
                "/graphql",
                Some(GOOD),
                "subscription { projectChanged { name } }",
            ),
        )
        .await,
    )
    .await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_UNKNOWN_OPERATION.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_federated_route_flagged_streaming_is_403_unknown_operation() {
    let (gateway, calls) = routed().await;

    let refused =
        refusal(send(&gateway, graphql("/stream/graphql", Some(GOOD), QUERY)).await).await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_UNKNOWN_OPERATION.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_subscription_socket_on_a_federated_route_is_never_opened() {
    let (gateway, calls) = routed().await;
    let upgrade = Request::get("/stream/graphql")
        .header("host", HOST)
        .header(AUTHORIZATION, format!("Bearer {GOOD}"))
        .header("connection", "upgrade")
        .header(UPGRADE, "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("sec-websocket-protocol", "graphql-transport-ws")
        .body(Body::empty())
        .unwrap();

    let response = send(&gateway, upgrade).await;

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(calls.all().is_empty());
}

// The plans of federated operations (Story 8.1 of issue #27)

/// The document cache of the pipeline, counting its lookups: a request whose plan is cached never
/// looks its document up.
#[derive(Debug)]
struct CountedDocuments {
    inner: MokaDocumentCache,
    lookups: AtomicUsize,
}

impl CountedDocuments {
    fn new() -> Self {
        Self {
            inner: MokaDocumentCache::new(DocumentCacheSettings {
                capacity_bytes: 1 << 20,
                time_to_idle: Duration::from_mins(1),
            }),
            lookups: AtomicUsize::new(0),
        }
    }

    fn lookups(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }
}

impl DocumentCache for CountedDocuments {
    fn get(
        &self,
        service: &ServiceName,
        key: DocumentKey,
        document: &str,
    ) -> Option<AnalyzedDocument> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.inner.get(service, key, document)
    }

    fn insert(
        &self,
        service: &ServiceName,
        key: DocumentKey,
        document: &str,
        analyzed: AnalyzedDocument,
    ) {
        self.inner.insert(service, key, document, analyzed);
    }
}

/// The gateway over the supergraph `hash`, forwarding to the router at `router`, with the plan
/// cache `plans` and the counted document cache it returns.
fn planned(
    hash: &str,
    router: SocketAddr,
    plans: &Arc<MokaFederatedPlanCache>,
) -> (Gateway, Arc<CountedDocuments>) {
    let documents = Arc::new(CountedDocuments::new());
    let plans: Arc<dyn FederatedPlanCache> = Arc::<MokaFederatedPlanCache>::clone(plans);
    let gateway = gateway_with(
        snapshot(Some((hash, STUB_AND_IAM))),
        forwarder(Some(router)),
        ParseBudgetSettings::default(),
        Arc::<CountedDocuments>::clone(&documents),
        |pipeline| pipeline.with_federated_plans(plans),
    );
    (gateway, documents)
}

/// `POST /graphql` of the operation `document` with `variables` and the bearer `token`.
fn graphql_with(token: &str, document: &str, variables: &serde_json::Value) -> Request<Body> {
    let body = serde_json::json!({ "query": document, "variables": variables }).to_string();
    Request::post("/graphql")
        .header("host", HOST)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn an_operation_of_two_subjects_is_planned_once_and_each_is_decided_by_its_grants() {
    let (address, calls) = fake_router().await;
    let plans = Arc::new(MokaFederatedPlanCache::new(100));
    let (gateway, documents) = planned("a1", address, &plans);

    let allowed = send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await;
    let refused = refusal(send(&gateway, graphql("/graphql", Some(OTHER), QUERY)).await).await;

    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_PERMISSION_MISSING.to_owned()
        )
    );
    assert_eq!(
        documents.lookups(),
        1,
        "the second request reads the cached plan"
    );
    assert_eq!(plans.entry_count(), 1);
    assert_eq!(calls.all().len(), 1);
}

#[tokio::test]
async fn a_new_supergraph_hash_plans_the_operation_again() {
    let (address, calls) = fake_router().await;
    let plans = Arc::new(MokaFederatedPlanCache::new(100));
    let (old, old_documents) = planned("a1", address, &plans);
    let (new, new_documents) = planned("a2", address, &plans);

    let before = send(&old, graphql("/graphql", Some(GOOD), QUERY)).await;
    let after = send(&new, graphql("/graphql", Some(GOOD), QUERY)).await;

    assert_eq!(
        (before.status(), after.status()),
        (StatusCode::OK, StatusCode::OK)
    );
    assert_eq!((old_documents.lookups(), new_documents.lookups()), (1, 1));
    assert_eq!(plans.entry_count(), 2);
    assert_eq!(calls.all().len(), 2);
}

#[tokio::test]
async fn requests_that_differ_only_in_skip_variables_share_one_plan_that_needs_every_field() {
    let (address, calls) = fake_router().await;
    let plans = Arc::new(MokaFederatedPlanCache::new(100));
    let (gateway, documents) = planned("a1", address, &plans);
    let document = "query Names($hide: Boolean!) { projects { id name @skip(if: $hide) } }";
    let shown = serde_json::json!({ "hide": false });
    let hidden = serde_json::json!({ "hide": true });

    let holder_shown = send(&gateway, graphql_with(GOOD, document, &shown)).await;
    let holder_hidden = send(&gateway, graphql_with(GOOD, document, &hidden)).await;
    let other_hidden = refusal(send(&gateway, graphql_with(OTHER, document, &hidden)).await).await;

    assert_eq!(holder_shown.status(), StatusCode::OK);
    assert_eq!(holder_hidden.status(), StatusCode::OK);
    assert_eq!(other_hidden.2, TYPE_PERMISSION_MISSING);
    assert_eq!(documents.lookups(), 1);
    assert_eq!(plans.entry_count(), 1);
    assert_eq!(calls.all().len(), 2);
}

// Persisted queries (Story 7.5 of issue #27)

/// The problem of a persisted query whose hash names no trusted document.
const PERSISTED_QUERY_NOT_FOUND: &str = "/problems/persisted_query_not_found";

/// The problem of an inline document on a route flagged `trustedDocumentsOnly`.
const TRUSTED_DOCUMENT_REQUIRED: &str = "/problems/trusted_document_required";

/// The problem of a body that is not a GraphQL request the gateway accepts.
const MALFORMED_GRAPHQL_REQUEST: &str = "/problems/malformed_graphql_request";

/// The envelope of the persisted query `hash` with `variables`.
fn persisted(hash: &str, variables: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "variables": variables,
        "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
    })
}

/// `POST {path}` of the JSON `body` with the bearer `token`.
fn post_json(path: &str, token: &str, body: &serde_json::Value) -> Request<Body> {
    Request::post(path)
        .header("host", HOST)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn a_registered_hash_is_authorized_as_its_document_and_forwarded_without_the_extension() {
    let (gateway, calls) = routed().await;
    let variables = serde_json::json!({ "first": 2 });

    for path in ["/graphql", "/trusted/graphql"] {
        let response = send(
            &gateway,
            post_json(path, GOOD, &persisted(QUERY_HASH, &variables)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }

    let seen = calls.all();
    assert_eq!(seen.len(), 2);
    for call in &seen {
        let body: serde_json::Value = serde_json::from_slice(&call.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "variables": variables, "query": QUERY })
        );
    }
}

/// `request` with the `Content-Length` of the body the client sent, as a real client sends it.
fn with_client_length(request: Request<Body>) -> Request<Body> {
    let (mut parts, body) = request.into_parts();
    let length = axum::body::HttpBody::size_hint(&body).exact().unwrap();
    parts
        .headers
        .insert("content-length", length.to_string().parse().unwrap());
    Request::from_parts(parts, body)
}

#[tokio::test]
async fn a_rewritten_persisted_query_reaches_the_router_with_the_length_of_the_rewritten_body() {
    let (gateway, calls) = routed().await;
    let variables = serde_json::json!({ "first": 2 });

    let response = send(
        &gateway,
        with_client_length(post_json(
            "/graphql",
            GOOD,
            &persisted(QUERY_HASH, &variables),
        )),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let seen = calls.all();
    let body: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "variables": variables, "query": QUERY })
    );
    assert_eq!(
        seen[0].headers["content-length"],
        seen[0].body.len().to_string().as_str()
    );
}

#[tokio::test]
async fn a_registered_hash_is_denied_to_a_subject_without_the_keys_of_its_document() {
    let (gateway, calls) = routed().await;

    let refused = refusal(
        send(
            &gateway,
            post_json(
                "/graphql",
                OTHER,
                &persisted(QUERY_HASH, &serde_json::json!({})),
            ),
        )
        .await,
    )
    .await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TYPE_PERMISSION_MISSING.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn an_unknown_hash_is_400_persisted_query_not_found_and_never_reaches_the_router() {
    let (gateway, calls) = routed().await;
    let unknown = "0".repeat(64);

    let refused = refusal(
        send(
            &gateway,
            post_json(
                "/graphql",
                GOOD,
                &persisted(&unknown, &serde_json::json!({})),
            ),
        )
        .await,
    )
    .await;

    assert_eq!(
        refused,
        (
            StatusCode::BAD_REQUEST,
            PROBLEM.to_owned(),
            PERSISTED_QUERY_NOT_FOUND.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn an_inline_document_on_a_trusted_only_route_is_403_and_never_reaches_the_router() {
    let (gateway, calls) = routed().await;

    let refused =
        refusal(send(&gateway, graphql("/trusted/graphql", Some(GOOD), QUERY)).await).await;

    assert_eq!(
        refused,
        (
            StatusCode::FORBIDDEN,
            PROBLEM.to_owned(),
            TRUSTED_DOCUMENT_REQUIRED.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_hash_beside_a_different_document_is_400_malformed_and_never_reaches_the_router() {
    let (gateway, calls) = routed().await;
    let mut body = persisted(QUERY_HASH, &serde_json::json!({}));
    body["query"] = serde_json::Value::from("{ projects { id } }");

    let refused = refusal(send(&gateway, post_json("/graphql", GOOD, &body)).await).await;

    assert_eq!(
        refused,
        (
            StatusCode::BAD_REQUEST,
            PROBLEM.to_owned(),
            MALFORMED_GRAPHQL_REQUEST.to_owned()
        )
    );
    assert!(calls.all().is_empty());
}

#[tokio::test]
async fn a_registered_hash_and_its_inline_document_share_one_plan() {
    let (address, calls) = fake_router().await;
    let plans = Arc::new(MokaFederatedPlanCache::new(100));
    let (gateway, documents) = planned("a1", address, &plans);

    let hashed = send(
        &gateway,
        post_json(
            "/graphql",
            GOOD,
            &persisted(QUERY_HASH, &serde_json::json!({})),
        ),
    )
    .await;
    let inline = send(&gateway, graphql("/graphql", Some(GOOD), QUERY)).await;

    assert_eq!(
        (hashed.status(), inline.status()),
        (StatusCode::OK, StatusCode::OK)
    );
    assert_eq!(
        documents.lookups(),
        1,
        "the inline request reads the plan of the hash"
    );
    assert_eq!(plans.entry_count(), 1);
    assert_eq!(calls.all().len(), 2);
}

// The plans of trusted documents (Story 8.2 of issue #27)

#[tokio::test]
async fn the_first_hash_request_after_a_new_supergraph_reads_the_precomputed_plan_without_a_parse()
{
    let (address, calls) = fake_router().await;
    let plans = Arc::new(MokaFederatedPlanCache::new(100));
    let (old, _old_documents) = planned("a1", address, &plans);
    let (new, new_documents) = planned("a2", address, &plans);
    let mut precompute = PlanPrecompute::new(Arc::clone(&new.federated), 100);
    let (_stop, stopping) = watch::channel(false);
    let one = Refresh::Precomputed(Summary {
        planned: 1,
        cached: 0,
        unplanned: 0,
        skipped: 0,
    });

    let before = precompute.refresh(old.view.as_ref(), &stopping).await;
    let after = precompute.refresh(new.view.as_ref(), &stopping).await;
    let again = precompute.refresh(new.view.as_ref(), &stopping).await;
    let hashed = send(
        &new,
        post_json(
            "/graphql",
            GOOD,
            &persisted(QUERY_HASH, &serde_json::json!({})),
        ),
    )
    .await;

    assert_eq!((before, after, again), (one, one, Refresh::Unchanged));
    assert_eq!(hashed.status(), StatusCode::OK);
    assert_eq!(
        new_documents.lookups(),
        0,
        "the request reads the precomputed plan and parses nothing"
    );
    assert_eq!(plans.entry_count(), 2);
    assert_eq!(calls.all().len(), 1);
}

/// ADR 0042: an operation here can change data of every service, so no account is synthetic, even one
/// that the file lists for `federation`.
#[tokio::test]
async fn an_allowed_operation_with_a_token_of_the_qa_agents_never_reaches_the_router() {
    use super::test_traffic::{QA, accepted};
    let (address, calls) = fake_router().await;
    let gateway = gateway_with(
        snapshot(Some(("a1", STUB_AND_IAM))),
        forwarder(Some(address)),
        ParseBudgetSettings::default(),
        Arc::new(MokaDocumentCache::new(DocumentCacheSettings {
            capacity_bytes: 1 << 20,
            time_to_idle: Duration::from_mins(1),
        })),
        |pipeline| pipeline.with_test_traffic(accepted()),
    );
    let mut request = graphql("/graphql", Some(GOOD), QUERY);
    let headers = request.headers_mut();
    headers.insert("x-vilna-synthetic", QA.parse().unwrap());

    let (status, _content_type, kind) = refusal(send(&gateway, request).await).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(kind, "/problems/synthetic_tenant_required");
    assert!(calls.all().is_empty());
}
