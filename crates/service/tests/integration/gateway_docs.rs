//! The merged `OpenAPI` document and its viewer on the docs hosts of the public listener (Stories 2.5
//! and 2.6 of issue #27, ADR 0033) in process: a real [`Pipeline`] with a [`DocsCatalog`] over a snapshot double that the
//! tests replace, the prebuild task of production, and a forwarder that counts what reaches the
//! upstreams.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{Method, Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use http_body_util::BodyExt as _;
use iam_application::{
    FreshnessState, PolicyVersionBoard, RateLimitGate, RateLimitPorts, RateStoreBounds,
    RequestAuthorizer,
};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AccessTokenVerifier, BootClock as _, BootInstant, ChunkId, ForwardError, FreshnessRule,
    HttpMethod, LocalRateLimiter, OpenApiDocument, PolicySnapshot, PolicyVersion, PolicyView,
    RateLimitStore, RequestDigester, RevocationView, RouteFlag, RouteFlags, RouteState,
    ServiceName, TokenMemo, TokenRepository, UpstreamForwarder, UpstreamState, UpstreamTarget,
};
use iam_infrastructure::{
    CachingTokenRepository, MokaTokenMemo, SnapshotRevocationView, TokenMemoSettings,
};
use serde_json::{Value as Json, json};
use service::bootstrap::gateway::docs::{DocsCatalog, TYPE_DOCS_UNAVAILABLE, prebuild};
use service::bootstrap::gateway::pipeline::{
    ClientAddress, Pipeline, TYPE_RATE_LIMITED, UnauditedCommands, router,
};
use service::http::docs::DOCS_CONTENT_SECURITY_POLICY;
use sha2::{Digest as _, Sha256};
use shared_domain::{Clock, CommandBus};
use test_support::access_token::FakeAccessTokenVerifier;
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::id::SequenceUuidGenerator;
use test_support::local_rate_limiter::FakeLocalRateLimiter;
use test_support::rate_limit_store::FakeRateLimitStore;
use test_support::ready_peers::FakeReadyPeers;
use test_support::request_digester::FakeRequestDigester;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream;
use tokio::sync::watch;
use tower::ServiceExt as _;

const DOCS: &str = "docs.example.test";
const OTHER: &str = "api.example.test";
const PATH: &str = "/api/docs/openapi.json";
const HARD_BOUND: Duration = Duration::from_secs(15);

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

/// The published document of `name`: one `GET` operation on `path`.
fn openapi(name: &str, path: &str, fill: char) -> (ServiceName, OpenApiDocument) {
    let text = json!({
        "openapi": "3.1.0",
        "info": {"title": name, "version": "2.0.0"},
        "paths": {path: {"get": {"operationId": format!("{name}List"), "responses": {"200": {"description": "ok"}}}}}
    })
    .to_string();
    (
        ServiceName::new(name).unwrap(),
        OpenApiDocument {
            hash: ChunkId::new(&fill.to_string().repeat(64)).unwrap(),
            text,
        },
    )
}

/// The upstream of `name` and a route of it on `host` for `GET` and `HEAD` of `path`, anonymous
/// when `anonymous`.
fn route_on(
    rng: &mut TestRng,
    host: &str,
    path: &str,
    name: &str,
    anonymous: bool,
) -> (UpstreamState, RouteState) {
    let target = UpstreamState::of(upstream(rng, name, name).parts());
    let mut draft = route_draft(
        host,
        path,
        &[HttpMethod::Get, HttpMethod::Head],
        name,
        target.id,
    );
    draft.flags = RouteFlags::default().with(RouteFlag::Anonymous, anonymous);
    let route = RouteState::of(route(rng, &draft).parts());
    (target, route)
}

/// The snapshot at `at`: services `core` (behind a token) and, when `with_user`, `user`
/// (anonymous) routed on the docs host with their documents, then an anonymous catch-all route of
/// `core` on both hosts, which also matches the docs path.
fn snapshot(at: i64, with_user: bool) -> GatewaySnapshot {
    let mut rng = TestRng::from_env();
    let mut routes = vec![route_on(&mut rng, DOCS, "/api/projects", "core", false)];
    let (core, core_document) = openapi("core", "/api/projects", 'a');
    let mut snapshot = GatewaySnapshot::at(version(at))
        .with_route_table_version(version(1))
        .with_openapi_document(core, core_document);
    if with_user {
        routes.push(route_on(&mut rng, DOCS, "/api/users", "user", true));
        let (user, user_document) = openapi("user", "/api/users", 'b');
        snapshot = snapshot.with_openapi_document(user, user_document);
    }
    routes.push(route_on(&mut rng, DOCS, "/api/{rest:*}", "core", true));
    routes.push(route_on(&mut rng, OTHER, "/api/{rest:*}", "core", true));
    for (target, route) in routes {
        snapshot = snapshot.with_upstream(target).with_route(route);
    }
    snapshot
}

/// The merged document [`snapshot`] gives on the docs host.
fn expected(with_user: bool) -> Json {
    let mut paths = serde_json::Map::new();
    paths.insert(
        "/api/projects".to_owned(),
        json!({"get": {
            "operationId": "coreList",
            "responses": {"200": {"description": "ok"}},
            "tags": ["core"],
            "security": [{"bearerAuth": []}]
        }}),
    );
    let mut tags = vec![json!({"name": "core"})];
    if with_user {
        paths.insert(
            "/api/users".to_owned(),
            json!({"get": {
                "operationId": "userList",
                "responses": {"200": {"description": "ok"}},
                "tags": ["user"],
                "security": []
            }}),
        );
        tags.push(json!({"name": "user"}));
    }
    json!({
        "openapi": "3.1.0",
        "info": {"title": DOCS, "version": "1.0.0"},
        "servers": [{"url": format!("https://{DOCS}")}],
        "tags": tags,
        "paths": paths,
        "components": {"securitySchemes": {"bearerAuth": {
            "type": "http", "scheme": "bearer", "bearerFormat": "JWT"
        }}}
    })
}

/// A view whose published snapshot the test replaces.
#[derive(Debug, Default)]
struct SwappedView(Mutex<Option<Arc<dyn PolicySnapshot>>>);

impl SwappedView {
    fn publish(&self, snapshot: GatewaySnapshot) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(snapshot));
    }
}

impl PolicyView for SwappedView {
    fn current(&self) -> Option<Arc<dyn PolicySnapshot>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A forwarder that counts the requests that reach an upstream and answers 200 `upstream`.
#[derive(Debug, Default)]
struct CountingForwarder(AtomicUsize);

#[async_trait::async_trait]
impl UpstreamForwarder for CountingForwarder {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        _target: UpstreamTarget,
        _request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok((StatusCode::OK, "upstream").into_response())
    }
}

struct Gateway {
    router: Router,
    view: Arc<SwappedView>,
    catalog: Arc<DocsCatalog>,
    forwarder: Arc<CountingForwarder>,
    clock: Arc<FakeBootClock>,
}

/// How the pipeline of a test is wired.
struct Wiring {
    catalog: DocsCatalog,
    guard: Option<FakeLocalRateLimiter>,
}

fn gateway(initial: GatewaySnapshot) -> Gateway {
    gateway_with(
        initial,
        Wiring {
            catalog: DocsCatalog::new(vec![iam_domain::RouteHost::new(DOCS).unwrap()]),
            guard: None,
        },
    )
}

fn gateway_with(initial: GatewaySnapshot, wiring: Wiring) -> Gateway {
    let view = Arc::new(SwappedView::default());
    view.publish(initial);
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
        version(7),
    );
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(std::time::SystemTime::UNIX_EPOCH));
    let policy: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&view);
    let verifier: Arc<dyn AccessTokenVerifier> = Arc::new(FakeAccessTokenVerifier::default());
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 100,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(&clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(&policy)));
    let tokens = Arc::new(CachingTokenRepository::new(verifier, memo, revocations));
    let token_port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&tokens);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let authorizer = RequestAuthorizer::new(
        token_port,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        commands,
    );
    let forwarder = Arc::new(CountingForwarder::default());
    let catalog = Arc::new(wiring.catalog);
    let mut pipeline = Pipeline::new(
        policy,
        freshness,
        tokens,
        Arc::new(authorizer),
        Arc::<CountingForwarder>::clone(&forwarder),
    )
    .with_docs(Arc::clone(&catalog));
    if let Some(guard) = wiring.guard {
        pipeline = pipeline.with_rate_limits(Arc::new(gate(guard, &boot)));
    }
    Gateway {
        router: router(pipeline),
        view,
        catalog,
        forwarder,
        clock: boot,
    }
}

fn gate(guard: FakeLocalRateLimiter, boot: &Arc<FakeBootClock>) -> RateLimitGate {
    let local: Arc<dyn LocalRateLimiter> = Arc::new(guard);
    let store: Arc<dyn RateLimitStore> = Arc::new(FakeRateLimitStore::new());
    let digester: Arc<dyn RequestDigester> = Arc::new(FakeRequestDigester);
    RateLimitGate::new(
        RateLimitPorts {
            store,
            local,
            digester,
            clock: Arc::<FakeBootClock>::clone(boot),
            peers: Arc::new(FakeReadyPeers::new(1)),
        },
        RateStoreBounds {
            store_timeout: Duration::from_millis(50),
            breaker_open_duration: Duration::from_secs(1),
        },
    )
}

impl Gateway {
    /// Builds from the published snapshot, as the prebuild task does.
    fn prebuild_now(&self) {
        let snapshot = self.view.current().unwrap();
        self.catalog.refresh(snapshot.as_ref());
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.router.clone().oneshot(request).await.unwrap()
    }

    fn forwarded(&self) -> usize {
        self.forwarder.0.load(Ordering::SeqCst)
    }
}

fn docs_request(method: Method, host: &str) -> Request<Body> {
    request_to(method, host, PATH)
}

fn request_to(method: Method, host: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("host", host)
        .extension(ClientAddress::from(SocketAddr::from((
            [203, 0, 113, 9],
            4_000,
        ))))
        .body(Body::empty())
        .unwrap()
}

async fn bytes_of(response: Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

async fn problem_type(response: Response) -> String {
    let document: Json = serde_json::from_slice(&bytes_of(response).await).unwrap();
    document["type"].as_str().unwrap().to_owned()
}

fn header(response: &Response, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[tokio::test]
async fn a_docs_host_answers_the_merged_document_of_both_services_with_a_strong_etag() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();

    let response = gateway.send(docs_request(Method::GET, DOCS)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        header(&response, "cache-control").as_deref(),
        Some("no-cache")
    );
    let etag = header(&response, "etag").unwrap();
    let body = bytes_of(response).await;
    let hex: String = Sha256::digest(&body)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    assert_eq!(etag, format!("\"{hex}\""));
    let document: Json = serde_json::from_slice(&body).unwrap();
    assert_eq!(document, expected(true));
    assert_eq!(
        gateway.forwarded(),
        0,
        "the gateway answers the docs path itself"
    );
}

#[tokio::test]
async fn if_none_match_gets_304_and_a_snapshot_that_retires_a_service_gets_the_new_document() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    let etag = header(&gateway.send(docs_request(Method::GET, DOCS)).await, "etag").unwrap();

    let mut revalidation = docs_request(Method::GET, DOCS);
    revalidation
        .headers_mut()
        .insert(IF_NONE_MATCH, etag.parse().unwrap());
    let not_modified = gateway.send(revalidation).await;
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&not_modified, ETAG.as_str()), Some(etag.clone()));
    assert_eq!(bytes_of(not_modified).await, Vec::<u8>::new());

    gateway
        .view
        .publish(snapshot(8, false).with_route_table_version(version(8)));
    gateway.prebuild_now();
    let mut stale_tag = docs_request(Method::GET, DOCS);
    stale_tag
        .headers_mut()
        .insert(IF_NONE_MATCH, etag.parse().unwrap());
    let response = gateway.send(stale_tag).await;

    assert_eq!(response.status(), StatusCode::OK);
    let document: Json = serde_json::from_slice(&bytes_of(response).await).unwrap();
    assert_eq!(document, expected(false));
    assert!(document["paths"].get("/api/users").is_none());
}

#[tokio::test]
async fn head_answers_the_headers_of_the_document_without_its_bytes() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    let full = gateway.send(docs_request(Method::GET, DOCS)).await;
    let (etag, length) = (header(&full, "etag"), header(&full, "content-length"));

    let response = gateway.send(docs_request(Method::HEAD, DOCS)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, "etag"), etag);
    assert_eq!(header(&response, "content-length"), length);
    assert_eq!(bytes_of(response).await, Vec::<u8>::new());
    assert_eq!(gateway.forwarded(), 0);
}

#[tokio::test]
async fn the_prebuild_task_rebuilds_before_the_first_request_after_a_changed_snapshot_and_only_then()
 {
    let gateway = gateway(snapshot(7, true));
    let versions = Arc::new(PolicyVersionBoard::new());
    let (stop, stopping) = watch::channel(false);
    let published: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&gateway.view);
    let task = tokio::spawn(prebuild(
        Arc::clone(&gateway.catalog),
        published,
        Arc::clone(&versions),
        stopping,
    ));
    versions.note_published(Some(version(7)));
    wait_for_builds(&gateway.catalog, 1).await;

    gateway.view.publish(snapshot(8, true));
    versions.note_published(Some(version(8)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        gateway.catalog.builds(),
        1,
        "neither the documents nor the routes changed"
    );

    gateway
        .view
        .publish(snapshot(9, false).with_route_table_version(version(9)));
    versions.note_published(Some(version(9)));
    wait_for_builds(&gateway.catalog, 2).await;
    let response = gateway.send(docs_request(Method::GET, DOCS)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(gateway.catalog.builds(), 2, "the request built nothing");
    let document: Json = serde_json::from_slice(&bytes_of(response).await).unwrap();
    assert_eq!(document, expected(false));
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

async fn wait_for_builds(catalog: &DocsCatalog, builds: u64) {
    for _ in 0..500 {
        if catalog.builds() >= builds {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the documents were built {} times, not {builds}",
        catalog.builds()
    );
}

#[tokio::test]
async fn a_host_not_listed_routes_the_docs_path_through_the_route_table() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();

    let response = gateway.send(docs_request(Method::GET, OTHER)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(bytes_of(response).await, b"upstream");
    assert_eq!(gateway.forwarded(), 1);
}

#[tokio::test]
async fn a_stale_snapshot_is_a_503_iam_stale_on_the_docs_host() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    gateway.clock.advance(HARD_BOUND + Duration::from_millis(1));

    let response = gateway.send(docs_request(Method::GET, DOCS)).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem_type(response).await, "/problems/iam_stale");
}

#[tokio::test]
async fn a_document_above_the_cap_is_a_503_docs_unavailable() {
    let gateway = gateway_with(
        snapshot(7, true),
        Wiring {
            catalog: DocsCatalog::new(vec![iam_domain::RouteHost::new(DOCS).unwrap()]).capped(64),
            guard: None,
        },
    );
    gateway.prebuild_now();

    let response = gateway.send(docs_request(Method::GET, DOCS)).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem_type(response).await, TYPE_DOCS_UNAVAILABLE);
    assert_eq!(gateway.forwarded(), 0);
}

#[tokio::test]
async fn the_per_ip_guard_refuses_the_docs_path_before_the_document_is_read() {
    let gateway = gateway_with(
        snapshot(7, true),
        Wiring {
            catalog: DocsCatalog::new(vec![iam_domain::RouteHost::new(DOCS).unwrap()]),
            guard: Some(FakeLocalRateLimiter::failing()),
        },
    );
    gateway.prebuild_now();

    let response = gateway.send(docs_request(Method::GET, DOCS)).await;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(problem_type(response).await, TYPE_RATE_LIMITED);
}

#[tokio::test]
async fn the_per_ip_guard_admits_the_docs_path_under_its_limit() {
    let gateway = gateway_with(
        snapshot(7, true),
        Wiring {
            catalog: DocsCatalog::new(vec![iam_domain::RouteHost::new(DOCS).unwrap()]),
            guard: Some(FakeLocalRateLimiter::new()),
        },
    );
    gateway.prebuild_now();

    let response = gateway.send(docs_request(Method::GET, DOCS)).await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn another_path_of_a_docs_host_is_routed_as_before() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    let request = Request::get("/api/docsets")
        .header("host", DOCS)
        .body(Body::empty())
        .unwrap();

    let response = gateway.send(request).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(gateway.forwarded(), 1);
}

/// The values of every `href` and `src` attribute of `page`.
fn references(page: &str) -> Vec<String> {
    let mut values = Vec::new();
    for attribute in ["href=\"", "src=\""] {
        for part in page.split(attribute).skip(1) {
            values.push(part.split('"').next().unwrap().to_owned());
        }
    }
    values
}

#[tokio::test]
async fn a_docs_host_serves_the_viewer_page_with_a_content_security_policy() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();

    let response = gateway
        .send(request_to(Method::GET, DOCS, "/api/docs"))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        header(&response, "content-type")
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(
        header(&response, "content-security-policy").as_deref(),
        Some(DOCS_CONTENT_SECURITY_POLICY)
    );
    let page = String::from_utf8(bytes_of(response).await).unwrap();
    assert!(page.contains("swagger-ui"), "{page}");
    assert!(!page.contains("://"), "the page names a host: {page}");
    assert_eq!(
        gateway.forwarded(),
        0,
        "the gateway answers the viewer itself"
    );
}

#[tokio::test]
async fn the_viewer_configuration_loads_the_merged_document() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();

    let response = gateway
        .send(request_to(
            Method::GET,
            DOCS,
            "/api/docs/swagger-initializer.js",
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let script = String::from_utf8(bytes_of(response).await).unwrap();
    assert!(script.contains("\"/api/docs/openapi.json\""), "{script}");
    assert!(!script.contains("{{config}}"), "{script}");
    assert_eq!(gateway.forwarded(), 0);
}

#[tokio::test]
async fn every_asset_the_viewer_page_references_is_served_with_its_content_type() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    let page = gateway
        .send(request_to(Method::GET, DOCS, "/api/docs"))
        .await;
    let assets = references(&String::from_utf8(bytes_of(page).await).unwrap());
    assert_eq!(assets.len(), 5, "{assets:?}");

    for asset in assets {
        let response = gateway.send(request_to(Method::GET, DOCS, &asset)).await;

        assert_eq!(response.status(), StatusCode::OK, "{asset}");
        let is_style = std::path::Path::new(&asset)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("css"));
        let kind = if is_style {
            "text/css"
        } else {
            "text/javascript"
        };
        assert!(
            header(&response, "content-type").unwrap().starts_with(kind),
            "{asset}"
        );
        assert!(!bytes_of(response).await.is_empty(), "{asset}");
    }
    assert_eq!(gateway.forwarded(), 0);
}

#[tokio::test]
async fn an_unknown_viewer_asset_is_a_404_problem() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();

    let response = gateway
        .send(request_to(Method::GET, DOCS, "/api/docs/nested/nope.js"))
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header(&response, "content-type").as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(problem_type(response).await, "about:blank");
    assert_eq!(gateway.forwarded(), 0);
}

#[tokio::test]
async fn head_of_the_viewer_page_answers_its_headers_without_its_bytes() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    let full = gateway
        .send(request_to(Method::GET, DOCS, "/api/docs"))
        .await;
    let length = bytes_of(full).await.len();

    let response = gateway
        .send(request_to(Method::HEAD, DOCS, "/api/docs"))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, "content-length"),
        Some(length.to_string())
    );
    assert!(header(&response, "content-security-policy").is_some());
    assert_eq!(bytes_of(response).await, Vec::<u8>::new());
    assert_eq!(gateway.forwarded(), 0);
}

#[tokio::test]
async fn a_host_not_listed_routes_the_viewer_paths_through_the_route_table() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();

    for path in ["/api/docs", "/api/docs/swagger-ui.css", "/api/docs/nope.js"] {
        let response = gateway.send(request_to(Method::GET, OTHER, path)).await;

        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(bytes_of(response).await, b"upstream", "{path}");
    }
    assert_eq!(gateway.forwarded(), 3);
}

#[tokio::test]
async fn a_stale_snapshot_is_a_503_iam_stale_for_the_viewer() {
    let gateway = gateway(snapshot(7, true));
    gateway.prebuild_now();
    gateway.clock.advance(HARD_BOUND + Duration::from_millis(1));

    let response = gateway
        .send(request_to(Method::GET, DOCS, "/api/docs"))
        .await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem_type(response).await, "/problems/iam_stale");
}
