use std::io::Read as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::header::{
    ACCEPT_ENCODING, ALLOW, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, ETAG,
    IF_NONE_MATCH, RETRY_AFTER, VARY,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::Response;
use flate2::read::GzDecoder;
use http_body_util::BodyExt as _;
use iam_application::PolicyVersionBoard;
use iam_domain::{
    ChunkId, HttpMethod, OpenApiDocument, PolicySnapshot, PolicyVersion, PolicyView, RouteFlag,
    RouteFlags, RouteHost, RouteState, ServiceName, UpstreamState,
};
use serde_json::{Value as Json, json};
use sha2::{Digest as _, Sha256};
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::log::LogRecorder;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream;
use tokio::sync::watch;
use tracing::field::{Field, Visit};
use tracing::subscriber::with_default;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::{Layer, Registry};

use super::viewer::DocsPath;
use super::{
    BUILDS_METRIC, BYTES_METRIC, DocsCatalog, MAX_DOCUMENT_BYTES, PREBUILD_TASK,
    TYPE_DOCS_UNAVAILABLE, UNAVAILABLE_METRIC, log_not_refreshed,
};
use crate::bootstrap::{TaskMode, TaskSupervisor};

const DOCS: &str = "api.example.test";
const OTHER: &str = "other.example.test";

fn host(value: &str) -> RouteHost {
    RouteHost::new(value).unwrap()
}

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

fn hash(fill: char) -> ChunkId {
    ChunkId::new(&fill.to_string().repeat(64)).unwrap()
}

/// A document of `name` with one `GET` operation on `path`.
fn openapi(name: &str, path: &str, fill: char) -> (ServiceName, OpenApiDocument) {
    let text = json!({
        "openapi": "3.1.0",
        "info": {"title": name, "version": "1.0.0"},
        "paths": {path: {"get": {"operationId": format!("{name}-get"), "responses": {"200": {"description": "ok"}}}}}
    })
    .to_string();
    (
        service(name),
        OpenApiDocument {
            hash: hash(fill),
            text,
        },
    )
}

/// A route of `service` on `host` for `GET path`, anonymous when `anonymous`.
fn route_of(rng: &mut TestRng, host: &str, path: &str, name: &str, anonymous: bool) -> RouteState {
    let target = UpstreamState::of(upstream(rng, name, name).parts());
    let mut draft = route_draft(host, path, &[HttpMethod::Get], name, target.id);
    draft.flags = RouteFlags::default().with(RouteFlag::Anonymous, anonymous);
    RouteState::of(route(rng, &draft).parts())
}

/// Two services on the docs host: `core` behind a token, `user` anonymous.
fn two_services(at: i64) -> GatewaySnapshot {
    let mut rng = TestRng::from_env();
    let (core, core_document) = openapi("core", "/api/projects", 'a');
    let (user, user_document) = openapi("user", "/api/users", 'b');
    GatewaySnapshot::at(version(at))
        .with_route_table_version(version(1))
        .with_route(route_of(&mut rng, DOCS, "/api/projects", "core", false))
        .with_route(route_of(&mut rng, DOCS, "/api/users", "user", true))
        .with_openapi_document(core, core_document)
        .with_openapi_document(user, user_document)
}

fn catalog() -> DocsCatalog {
    DocsCatalog::new(vec![host(DOCS)])
}

/// The parts of a request with `method` and no header.
fn parts(method: Method) -> Parts {
    Request::builder()
        .method(method)
        .body(())
        .unwrap()
        .into_parts()
        .0
}

fn get(catalog: &DocsCatalog, snapshot: &dyn PolicySnapshot, headers: &HeaderMap) -> Response {
    catalog.answer(snapshot, DOCS, &Method::GET, headers)
}

async fn body_of(response: Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

async fn json_of(response: Response) -> Json {
    serde_json::from_slice(&body_of(response).await).unwrap()
}

fn header(response: &Response, name: axum::http::HeaderName) -> Option<&str> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

fn quoted_sha256(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    format!("\"{hex}\"")
}

fn if_none_match(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(IF_NONE_MATCH, HeaderValue::from_str(value).unwrap());
    headers
}

#[tokio::test]
async fn serves_the_prebuilt_document_with_a_strong_etag_and_no_cache() {
    let snapshot = two_services(7);
    let catalog = catalog();
    assert!(catalog.refresh(&snapshot));

    let response = get(&catalog, &snapshot, &HeaderMap::new());

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, CONTENT_TYPE), Some("application/json"));
    assert_eq!(header(&response, CACHE_CONTROL), Some("no-cache"));
    let etag = header(&response, ETAG).unwrap().to_owned();
    let length = header(&response, CONTENT_LENGTH).unwrap().to_owned();
    let body = body_of(response).await;
    assert_eq!(etag, quoted_sha256(&body));
    assert_eq!(length, body.len().to_string());
    let document: Json = serde_json::from_slice(&body).unwrap();
    assert_eq!(document["openapi"], json!("3.1.0"));
    assert_eq!(
        document["servers"],
        json!([{"url": format!("https://{DOCS}")}])
    );
    assert_eq!(
        document["tags"],
        json!([{"name": "core"}, {"name": "user"}])
    );
    assert_eq!(
        document["paths"]["/api/projects"]["get"]["security"],
        json!([{"bearerAuth": []}])
    );
    assert_eq!(
        document["paths"]["/api/users"]["get"]["security"],
        json!([])
    );
}

#[tokio::test]
async fn an_operation_routed_to_another_service_or_not_routed_is_left_out() {
    let mut rng = TestRng::from_env();
    let (core, core_document) = openapi("core", "/api/projects", 'a');
    let (user, user_document) = openapi("user", "/api/users", 'b');
    let snapshot = GatewaySnapshot::at(version(3))
        .with_route(route_of(&mut rng, DOCS, "/api/projects", "user", false))
        .with_route(route_of(&mut rng, OTHER, "/api/users", "user", false))
        .with_openapi_document(core, core_document)
        .with_openapi_document(user, user_document);
    let catalog = catalog();
    catalog.refresh(&snapshot);

    let document = json_of(get(&catalog, &snapshot, &HeaderMap::new())).await;

    assert_eq!(document["paths"], json!({}));
    assert_eq!(document["tags"], json!([]));
}

#[tokio::test]
async fn a_head_request_gets_the_headers_of_the_document_without_its_bytes() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let full = get(&catalog, &snapshot, &HeaderMap::new());
    let (etag, length) = (
        header(&full, ETAG).unwrap().to_owned(),
        header(&full, CONTENT_LENGTH).unwrap().to_owned(),
    );

    let response = catalog.answer(&snapshot, DOCS, &Method::HEAD, &HeaderMap::new());

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, ETAG), Some(etag.as_str()));
    assert_eq!(header(&response, CONTENT_LENGTH), Some(length.as_str()));
    assert_eq!(header(&response, CONTENT_TYPE), Some("application/json"));
    assert_eq!(body_of(response).await, Vec::<u8>::new());
}

#[tokio::test]
async fn if_none_match_naming_the_etag_is_answered_304_without_a_body() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let etag = header(&get(&catalog, &snapshot, &HeaderMap::new()), ETAG)
        .unwrap()
        .to_owned();

    for value in [
        etag.clone(),
        format!("W/{etag}"),
        format!("\"other\", {etag}"),
        "*".to_owned(),
    ] {
        let response = get(&catalog, &snapshot, &if_none_match(&value));

        assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{value}");
        assert_eq!(header(&response, ETAG), Some(etag.as_str()));
        assert_eq!(header(&response, CACHE_CONTROL), Some("no-cache"));
        assert_eq!(header(&response, CONTENT_TYPE), None);
        assert_eq!(body_of(response).await, Vec::<u8>::new());
    }
}

#[tokio::test]
async fn if_none_match_naming_another_etag_gets_the_document() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);

    let response = get(
        &catalog,
        &snapshot,
        &if_none_match("\"stale\", W/\"older\""),
    );

    assert_eq!(response.status(), StatusCode::OK);
    assert_ne!(body_of(response).await, Vec::<u8>::new());
}

#[tokio::test]
async fn another_method_is_refused_405_with_the_allowed_methods() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);

    let response = catalog.answer(&snapshot, DOCS, &Method::POST, &HeaderMap::new());

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(header(&response, ALLOW), Some("GET, HEAD"));
}

#[tokio::test]
async fn respond_answers_the_document_the_page_and_the_assets() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let respond = |target: &DocsPath, method: &Method| {
        catalog.respond(&snapshot, DOCS, target, &parts(method.clone()))
    };

    let document = respond(&DocsPath::Document, &Method::GET);
    assert_eq!(document.status(), StatusCode::OK);
    assert_eq!(header(&document, CONTENT_TYPE), Some("application/json"));
    assert!(header(&document, ETAG).is_some());
    let page = respond(&DocsPath::Page, &Method::GET);
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        header(&page, CONTENT_TYPE),
        Some("text/html; charset=utf-8")
    );
    let style = respond(&DocsPath::Asset("swagger-ui.css".to_owned()), &Method::HEAD);
    assert_eq!(style.status(), StatusCode::OK);
    assert_eq!(body_of(style).await, Vec::<u8>::new());
    let unknown = respond(&DocsPath::Asset("nope.js".to_owned()), &Method::GET);
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn respond_refuses_another_method_405_on_every_docs_path() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);

    for target in [
        DocsPath::Document,
        DocsPath::Page,
        DocsPath::Asset("swagger-ui.css".to_owned()),
    ] {
        let response = catalog.respond(&snapshot, DOCS, &target, &parts(Method::POST));

        assert_eq!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{target:?}"
        );
        assert_eq!(header(&response, ALLOW), Some("GET, HEAD"), "{target:?}");
    }
}

#[tokio::test]
async fn nothing_built_for_the_snapshot_of_the_request_is_503_docs_unavailable_with_retry_after() {
    let snapshot = two_services(7);
    let catalog = catalog();

    let before = get(&catalog, &snapshot, &HeaderMap::new());
    catalog.refresh(&snapshot);
    let newer = two_services(8).with_route_table_version(version(8));
    let after = get(&catalog, &newer, &HeaderMap::new());

    for response in [before, after] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(header(&response, RETRY_AFTER), Some("1"));
        assert_eq!(
            json_of(response).await["type"],
            json!(TYPE_DOCS_UNAVAILABLE)
        );
    }
}

#[tokio::test]
async fn a_document_above_the_cap_is_503_docs_unavailable_and_one_at_the_cap_is_served() {
    let snapshot = two_services(7);
    let reference = catalog();
    reference.refresh(&snapshot);
    let size = body_of(get(&reference, &snapshot, &HeaderMap::new()))
        .await
        .len();

    let at_cap = catalog().capped(size);
    at_cap.refresh(&snapshot);
    let above = catalog().capped(size - 1);
    above.refresh(&snapshot);

    assert_eq!(
        get(&at_cap, &snapshot, &HeaderMap::new()).status(),
        StatusCode::OK
    );
    let refused = get(&above, &snapshot, &HeaderMap::new());
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(header(&refused, RETRY_AFTER), None);
    assert_eq!(json_of(refused).await["type"], json!(TYPE_DOCS_UNAVAILABLE));
}

#[test]
fn the_cap_is_32_mib() {
    assert_eq!(MAX_DOCUMENT_BYTES, 33_554_432);
}

#[test]
fn rebuilds_only_when_the_documents_or_the_route_table_change() {
    let catalog = catalog();
    assert_eq!(catalog.builds(), 0);

    assert!(catalog.refresh(&two_services(7)));
    assert!(!catalog.refresh(&two_services(9)), "a new version alone");
    assert_eq!(catalog.builds(), 1);

    assert!(catalog.refresh(&two_services(10).with_route_table_version(version(10))));
    assert_eq!(catalog.builds(), 2);

    let (core, changed) = openapi("core", "/api/projects", 'c');
    assert!(
        catalog.refresh(
            &two_services(11)
                .with_route_table_version(version(10))
                .with_openapi_document(core, changed)
        )
    );
    assert_eq!(catalog.builds(), 3);
}

#[tokio::test]
async fn a_document_that_is_not_json_is_left_out() {
    let mut rng = TestRng::from_env();
    let (core, core_document) = openapi("core", "/api/projects", 'a');
    let snapshot = GatewaySnapshot::at(version(3))
        .with_route(route_of(&mut rng, DOCS, "/api/projects", "core", false))
        .with_openapi_document(core, core_document)
        .with_openapi_document(
            service("broken"),
            OpenApiDocument {
                hash: hash('d'),
                text: "{not json".to_owned(),
            },
        );
    let catalog = catalog();
    catalog.refresh(&snapshot);

    let document = json_of(get(&catalog, &snapshot, &HeaderMap::new())).await;

    assert_eq!(document["tags"], json!([{"name": "core"}]));
}

#[tokio::test]
async fn a_document_with_an_unresolved_reference_is_still_served() {
    let mut rng = TestRng::from_env();
    let text = json!({"paths": {"/api/projects": {"get": {"responses": {"200": {"$ref": "#/components/responses/Missing"}}}}}})
        .to_string();
    let snapshot = GatewaySnapshot::at(version(3))
        .with_route(route_of(&mut rng, DOCS, "/api/projects", "core", false))
        .with_openapi_document(
            service("core"),
            OpenApiDocument {
                hash: hash('a'),
                text,
            },
        );
    let catalog = catalog();
    catalog.refresh(&snapshot);

    let document = json_of(get(&catalog, &snapshot, &HeaderMap::new())).await;

    assert_eq!(
        document["paths"]["/api/projects"]["get"]["responses"]["200"],
        json!({"$ref": "#/components/responses/Missing"})
    );
}

#[test]
fn knows_its_docs_hosts() {
    let catalog = catalog();

    assert!(catalog.serves(DOCS));
    assert!(!catalog.serves(OTHER));
    assert!(!catalog.is_empty());
    assert!(DocsCatalog::new(Vec::new()).is_empty());
}

#[tokio::test]
async fn a_host_without_a_document_of_its_own_is_503() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);

    let response = catalog.answer(&snapshot, OTHER, &Method::GET, &HeaderMap::new());

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(header(&response, RETRY_AFTER), None);
}

/// A view whose published snapshot the test replaces, counting how often it is read.
#[derive(Debug, Default)]
struct SwappedView {
    snapshot: Mutex<Option<Arc<dyn PolicySnapshot>>>,
    loads: AtomicUsize,
}

impl SwappedView {
    fn publish(&self, snapshot: GatewaySnapshot) {
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(snapshot));
    }

    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }
}

impl PolicyView for SwappedView {
    fn current(&self) -> Option<Arc<dyn PolicySnapshot>> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn eventually(catalog: &DocsCatalog, builds: u64) {
    for _ in 0..500 {
        if catalog.builds() >= builds {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "the catalogue built {} times, not {builds}",
        catalog.builds()
    );
}

#[tokio::test]
async fn the_task_builds_at_start_and_after_every_announced_version_until_stopped() {
    let view = Arc::new(SwappedView::default());
    let versions = Arc::new(PolicyVersionBoard::new());
    let catalog = Arc::new(catalog());
    let (stop, stopping) = watch::channel(false);
    let published: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&view);
    let task = tokio::spawn(super::prebuild(
        Arc::clone(&catalog),
        published,
        Arc::clone(&versions),
        stopping,
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(catalog.builds(), 0, "nothing is published yet");

    view.publish(two_services(7));
    versions.note_published(Some(version(7)));
    eventually(&catalog, 1).await;

    view.publish(two_services(8).with_route_table_version(version(8)));
    versions.note_published(Some(version(8)));
    eventually(&catalog, 2).await;
    let loads = view.loads();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        view.loads() <= loads + 1,
        "the task waits for the next version instead of reading the view again and again"
    );

    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(catalog.builds(), 2);
}

#[tokio::test]
async fn the_task_rechecks_the_published_snapshot_without_an_announcement() {
    let view = Arc::new(SwappedView::default());
    let catalog = Arc::new(catalog());
    let (stop, stopping) = watch::channel(false);
    let published: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&view);
    let task = tokio::spawn(super::prebuild(
        Arc::clone(&catalog),
        published,
        Arc::new(PolicyVersionBoard::new()),
        stopping,
    ));

    view.publish(two_services(7));
    eventually(&catalog, 1).await;

    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_task_is_started_only_for_a_catalogue_with_a_docs_host() {
    let (_stop, stopping) = watch::channel(false);
    let mut tasks = TaskSupervisor::new(TaskMode::Test, stopping);
    let view: Arc<dyn PolicyView> = Arc::new(SwappedView::default());
    let versions = Arc::new(PolicyVersionBoard::new());

    super::spawn_prebuild(
        &mut tasks,
        &Arc::new(DocsCatalog::new(Vec::new())),
        Arc::clone(&view),
        Arc::clone(&versions),
    );
    assert!(tasks.is_empty());

    super::spawn_prebuild(&mut tasks, &Arc::new(catalog()), view, versions);
    assert_eq!(tasks.len(), 1);
    assert_eq!(PREBUILD_TASK, "gateway-docs-prebuild");
}

fn accepting(encodings: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_str(encodings).unwrap());
    headers
}

fn decoded(encoding: &str, bytes: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    match encoding {
        "gzip" => GzDecoder::new(bytes).read_to_end(&mut decoded),
        _ => brotli::Decompressor::new(bytes, 4096).read_to_end(&mut decoded),
    }
    .unwrap();
    decoded
}

/// The identity body of the document of `two_services(7)`, built by `catalog`.
async fn identity_body(catalog: &DocsCatalog, snapshot: &dyn PolicySnapshot) -> Vec<u8> {
    body_of(get(catalog, snapshot, &HeaderMap::new())).await
}

#[tokio::test]
async fn br_is_served_to_a_request_that_accepts_br_and_gzip() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let identity = identity_body(&catalog, &snapshot).await;

    let response = get(&catalog, &snapshot, &accepting("br, gzip"));

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, CONTENT_ENCODING), Some("br"));
    assert_eq!(header(&response, VARY), Some("accept-encoding"));
    assert_eq!(header(&response, CONTENT_TYPE), Some("application/json"));
    assert_eq!(header(&response, CACHE_CONTROL), Some("no-cache"));
    let etag = header(&response, ETAG).unwrap().to_owned();
    let length = header(&response, CONTENT_LENGTH).unwrap().to_owned();
    let body = body_of(response).await;
    assert_eq!(etag, quoted_sha256(&body));
    assert_ne!(etag, quoted_sha256(&identity));
    assert_eq!(length, body.len().to_string());
    assert_eq!(decoded("br", &body), identity);
}

#[tokio::test]
async fn gzip_is_served_when_br_is_refused_with_q_zero() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let identity = identity_body(&catalog, &snapshot).await;

    let response = get(&catalog, &snapshot, &accepting("gzip;q=1, br;q=0"));

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, CONTENT_ENCODING), Some("gzip"));
    assert_eq!(header(&response, VARY), Some("accept-encoding"));
    let etag = header(&response, ETAG).unwrap().to_owned();
    let body = body_of(response).await;
    assert_eq!(etag, quoted_sha256(&body));
    assert_eq!(decoded("gzip", &body), identity);
}

#[tokio::test]
async fn the_identity_body_is_served_without_content_encoding_when_nothing_stored_is_accepted() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let identity = identity_body(&catalog, &snapshot).await;

    for headers in [
        HeaderMap::new(),
        accepting("deflate, zstd"),
        accepting("*;q=0"),
    ] {
        let response = get(&catalog, &snapshot, &headers);

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(header(&response, CONTENT_ENCODING), None);
        assert_eq!(header(&response, VARY), Some("accept-encoding"));
        assert_eq!(
            header(&response, ETAG).map(str::to_owned),
            Some(quoted_sha256(&identity))
        );
        assert_eq!(body_of(response).await, identity);
    }
}

#[tokio::test]
async fn a_representation_etag_is_304_only_for_the_same_representation() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let br_etag = header(&get(&catalog, &snapshot, &accepting("br")), ETAG)
        .unwrap()
        .to_owned();
    let identity_etag = quoted_sha256(&identity_body(&catalog, &snapshot).await);

    let mut same = accepting("br");
    same.insert(IF_NONE_MATCH, HeaderValue::from_str(&br_etag).unwrap());
    let response = get(&catalog, &snapshot, &same);
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&response, ETAG), Some(br_etag.as_str()));
    assert_eq!(header(&response, VARY), Some("accept-encoding"));
    assert_eq!(header(&response, CONTENT_ENCODING), None);
    assert_eq!(body_of(response).await, Vec::<u8>::new());

    let mut other = accepting("br");
    other.insert(
        IF_NONE_MATCH,
        HeaderValue::from_str(&identity_etag).unwrap(),
    );
    let response = get(&catalog, &snapshot, &other);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, CONTENT_ENCODING), Some("br"));
    assert_eq!(header(&response, ETAG), Some(br_etag.as_str()));

    let mut identity = HeaderMap::new();
    identity.insert(IF_NONE_MATCH, HeaderValue::from_str(&br_etag).unwrap());
    assert_eq!(get(&catalog, &snapshot, &identity).status(), StatusCode::OK);
}

#[tokio::test]
async fn a_head_request_gets_the_headers_of_the_chosen_representation() {
    let snapshot = two_services(7);
    let catalog = catalog();
    catalog.refresh(&snapshot);
    let full = get(&catalog, &snapshot, &accepting("gzip"));
    let (etag, length) = (
        header(&full, ETAG).unwrap().to_owned(),
        header(&full, CONTENT_LENGTH).unwrap().to_owned(),
    );

    let response = catalog.answer(&snapshot, DOCS, &Method::HEAD, &accepting("gzip"));

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(header(&response, CONTENT_ENCODING), Some("gzip"));
    assert_eq!(header(&response, ETAG), Some(etag.as_str()));
    assert_eq!(header(&response, CONTENT_LENGTH), Some(length.as_str()));
    assert_eq!(body_of(response).await, Vec::<u8>::new());
}

#[tokio::test]
async fn the_encodings_are_compressed_once_per_build_and_never_per_request() {
    let snapshot = two_services(7);
    let catalog = DocsCatalog::new(vec![host(DOCS), host(OTHER)]);
    assert_eq!(catalog.compressions(), 0);

    catalog.refresh(&snapshot);
    assert_eq!(catalog.compressions(), 4, "gzip and br of each docs host");

    for encodings in ["br", "gzip", "identity", "br;q=0, gzip;q=0", "*"] {
        for _ in 0..8 {
            let response = get(&catalog, &snapshot, &accepting(encodings));
            assert_eq!(response.status(), StatusCode::OK);
            body_of(response).await;
        }
    }
    assert_eq!(catalog.compressions(), 4, "no request compressed");

    assert!(!catalog.refresh(&two_services(8)));
    assert_eq!(catalog.compressions(), 4, "nothing rebuilt");
}

#[test]
fn a_document_above_the_cap_is_not_compressed() {
    let catalog = catalog().capped(1);

    catalog.refresh(&two_services(7));

    assert_eq!(catalog.builds(), 1);
    assert_eq!(catalog.compressions(), 0);
}

/// The events of `metric` that `recorder` saw.
fn metric_events(recorder: &LogRecorder, metric: &str) -> Vec<test_support::log::LogLine> {
    recorder
        .lines()
        .into_iter()
        .filter(|line| line.field("metric") == Some(metric))
        .collect()
}

#[tokio::test]
async fn a_build_counts_once_and_reports_the_bytes_of_every_stored_representation() {
    let (recorder, _guard) = LogRecorder::install();
    let snapshot = two_services(7);
    let catalog = catalog();

    catalog.refresh(&snapshot);
    catalog.refresh(&two_services(9));
    let mut stored = 0;
    for encodings in ["identity", "gzip", "br"] {
        let response = get(&catalog, &snapshot, &accepting(encodings));
        stored += body_of(response).await.len();
    }

    assert_eq!(metric_events(&recorder, BUILDS_METRIC).len(), 1);
    let bytes = metric_events(&recorder, BYTES_METRIC);
    assert_eq!(bytes.len(), 1);
    assert_eq!(bytes[0].field("bytes"), Some(stored.to_string().as_str()));
    assert_eq!(metric_events(&recorder, UNAVAILABLE_METRIC), Vec::new());
}

#[test]
fn a_rebuild_reports_the_bytes_of_the_new_set_and_a_document_above_the_cap_counts_by_host() {
    let (recorder, _guard) = LogRecorder::install();
    let catalog = DocsCatalog::new(vec![host(DOCS), host(OTHER)]).capped(1);

    catalog.refresh(&two_services(7));

    assert_eq!(metric_events(&recorder, BUILDS_METRIC).len(), 1);
    let bytes = metric_events(&recorder, BYTES_METRIC);
    assert_eq!(bytes[0].field("bytes"), Some("0"));
    let unavailable = metric_events(&recorder, UNAVAILABLE_METRIC);
    let hosts: Vec<_> = unavailable.iter().map(|line| line.field("host")).collect();
    assert_eq!(hosts, [Some(DOCS), Some(OTHER)]);
}

/// The fields of the warnings that a layer saw, as `name=value` texts with the message first.
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<Vec<String>>>>);

struct Fields(Vec<String>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push(format!("{}={value:?}", field.name()));
    }
}

impl<S: Subscriber> Layer<S> for Warnings {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        if *event.metadata().level() == Level::WARN {
            let mut fields = Fields(Vec::new());
            event.record(&mut fields);
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(fields.0);
        }
    }
}

#[test]
fn an_unresolved_reference_is_warned_with_its_host_service_and_references() {
    let mut rng = TestRng::from_env();
    let text = json!({"paths": {"/api/projects": {"get": {"responses": {"200": {"$ref": "#/components/responses/Missing"}}}}}})
        .to_string();
    let snapshot = GatewaySnapshot::at(version(3))
        .with_route(route_of(&mut rng, DOCS, "/api/projects", "core", false))
        .with_openapi_document(
            service("core"),
            OpenApiDocument {
                hash: hash('a'),
                text,
            },
        );
    let warnings = Warnings::default();

    with_default(Registry::default().with(warnings.clone()), || {
        catalog().refresh(&snapshot);
    });

    let seen = warnings
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(seen.len(), 1);
    let line = seen[0].join(" ");
    assert!(line.contains(&format!("host={DOCS}")), "{line}");
    assert!(line.contains("service=core"), "{line}");
    assert!(line.contains("#/components/responses/Missing"), "{line}");
}

#[test]
fn a_document_that_resolves_every_reference_warns_of_nothing() {
    let mut rng = TestRng::from_env();
    let snapshot = GatewaySnapshot::at(version(3))
        .with_route(route_of(&mut rng, DOCS, "/api/projects", "core", false))
        .with_openapi_document(
            service("core"),
            OpenApiDocument {
                hash: hash('a'),
                text: json!({"paths": {"/api/projects": {"get": {}}}}).to_string(),
            },
        );
    let warnings = Warnings::default();

    with_default(Registry::default().with(warnings.clone()), || {
        catalog().refresh(&snapshot);
    });

    assert!(
        warnings
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
}

#[test]
fn the_events_of_the_merged_documents_name_their_metric_and_values() {
    let (recorder, _guard) = LogRecorder::install();

    super::emit_built(12);
    super::log_oversized(&RouteHost::new("api.example.test").unwrap(), 10);
    super::log_compression();
    super::log_not_json(&ServiceName::new("core").unwrap());

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.message, line.fields))
        .collect();
    let expected = [
        (
            Level::INFO,
            "the merged OpenAPI documents were built".to_owned(),
            vec![("metric".to_owned(), BUILDS_METRIC.to_owned())],
        ),
        (
            Level::INFO,
            "the merged OpenAPI documents weigh this many bytes".to_owned(),
            vec![
                ("metric".to_owned(), BYTES_METRIC.to_owned()),
                ("bytes".to_owned(), "12".to_owned()),
            ],
        ),
        (
            Level::ERROR,
            "the merged OpenAPI document is above the size cap and is not served".to_owned(),
            vec![
                ("operation".to_owned(), "docs.build".to_owned()),
                ("dependency".to_owned(), "process".to_owned()),
                ("error.kind".to_owned(), "overloaded".to_owned()),
                ("metric".to_owned(), UNAVAILABLE_METRIC.to_owned()),
                ("host".to_owned(), "api.example.test".to_owned()),
                ("max_bytes".to_owned(), "10".to_owned()),
            ],
        ),
        (
            Level::DEBUG,
            "an encoding of the merged OpenAPI document was compressed".to_owned(),
            vec![("metric".to_owned(), super::COMPRESSIONS_METRIC.to_owned())],
        ),
        (
            Level::WARN,
            "the published OpenAPI document of a service is not JSON and is left out".to_owned(),
            vec![("target_service".to_owned(), "core".to_owned())],
        ),
    ];
    assert_eq!(lines, expected);
}

#[test]
fn the_references_a_service_leaves_unresolved_are_named() {
    let (recorder, _guard) = LogRecorder::install();

    let references = std::collections::BTreeSet::from(["#/x".to_owned()]);
    super::warn_unresolved(
        &RouteHost::new("api.example.test").unwrap(),
        &ServiceName::new("core").unwrap(),
        &references,
    );

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.message, line.fields))
        .collect();
    let expected = [(
        Level::WARN,
        "the OpenAPI document of a service holds references the merged document leaves unresolved"
            .to_owned(),
        vec![
            ("host".to_owned(), "api.example.test".to_owned()),
            ("target_service".to_owned(), "core".to_owned()),
            ("references".to_owned(), "#/x".to_owned()),
        ],
    )];
    assert_eq!(lines, expected);
}

#[tokio::test]
async fn a_build_that_panicked_is_logged_with_its_kind() {
    let panicked = tokio::spawn(async { panic!("stub build panic") }).await;
    let (recorder, _guard) = LogRecorder::install();

    log_not_refreshed(&panicked.unwrap_err());

    let lines = recorder.lines();
    assert_eq!(lines[0].level, Level::ERROR);
    assert_eq!(lines[0].field("operation"), Some("docs.refresh"));
    assert_eq!(lines[0].field("error.kind"), Some("panic"));
}
