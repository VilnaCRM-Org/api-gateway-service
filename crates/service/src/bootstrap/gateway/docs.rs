//! The merged `OpenAPI` document of the docs hosts of the public listener (ADR 0033, Story 2.5).
//!
//! The document of every host of `GATEWAY_DOCS_HOSTS` is prebuilt from the published snapshot: the
//! `OpenAPI` documents IAM publishes and the route table the gateway routes with. It is rebuilt off
//! the request path, by the task of [`spawn_prebuild`], whenever a published snapshot changes the
//! documents or the route-table version, and swapped in at once with the sha256 of its body as its
//! strong `ETag`. A request never builds a document: it is answered from the prebuilt set when that
//! set was built from the same documents and route table as the snapshot of the request, and with
//! 503 `docs_unavailable` and `Retry-After: 1` while the set of that snapshot is still being built.
//! A document above [`MAX_DOCUMENT_BYTES`] is never served: it is logged and answered 503
//! `docs_unavailable`. The viewer of the document, at `/api/docs` and `/api/docs/{*file}`, is
//! answered by [`viewer`] (Story 2.6).

pub mod viewer;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use axum::body::{Body, Bytes};
use axum::http::header::{
    ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH, RETRY_AFTER,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_application::PolicyVersionBoard;
use iam_application::gateway::openapi_merge::merged_document_assembler::{
    MergedDocumentAssembler, OperationAccess, ServiceDocument,
};
use iam_domain::{
    ChunkId, HttpMethod, PolicySnapshot, PolicyVersion, PolicyView, RouteHost, RouteState,
    ServiceName,
};
use sha2::{Digest as _, Sha256};
use shared_application::http::Problem;
use tokio::sync::watch;

use self::viewer::DocsPath;
use crate::bootstrap::TaskSupervisor;

/// The path of the merged document on a docs host.
pub const DOCUMENT_PATH: &str = "/api/docs/openapi.json";

/// The largest merged document the gateway serves: 32 MiB (NFR-11).
pub const MAX_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;

/// The `type` of the 503 problem of a docs host whose document cannot be served.
pub const TYPE_DOCS_UNAVAILABLE: &str = "/problems/docs_unavailable";

/// The name of the task that prebuilds the documents.
pub const PREBUILD_TASK: &str = "gateway-docs-prebuild";

/// How often the prebuild task looks at the published snapshot when no new version is announced:
/// a snapshot can be replaced at the same version, by a rebootstrap.
const RECHECK_INTERVAL: Duration = Duration::from_secs(1);

/// What a prebuilt set of documents was built from: the published documents, by service and
/// content hash, and the version that last changed the route table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BuildKey {
    documents: Vec<(ServiceName, ChunkId)>,
    route_table: PolicyVersion,
}

impl BuildKey {
    fn of(snapshot: &dyn PolicySnapshot) -> Self {
        Self {
            documents: snapshot
                .openapi_documents()
                .into_iter()
                .map(|(service, document)| (service.clone(), document.hash.clone()))
                .collect(),
            route_table: snapshot.route_table_version(),
        }
    }
}

/// A document that can be served: its body and its strong `ETag`, as text and as a header value.
#[derive(Debug)]
struct Ready {
    body: Bytes,
    tag: String,
    etag: HeaderValue,
}

impl Ready {
    /// The document of `body`, with the sha256 of the bytes as its strong `ETag`.
    fn of(body: Vec<u8>) -> Option<Self> {
        let tag = etag_of(&body);
        let etag = HeaderValue::from_str(&tag).ok()?;
        Some(Self {
            body: Bytes::from(body),
            tag,
            etag,
        })
    }
}

/// The prebuilt document of one docs host.
#[derive(Debug)]
enum Prebuilt {
    /// The document can be served.
    Ready(Ready),
    /// The document is above the size cap.
    Unavailable,
}

/// The documents of every docs host, built from one snapshot.
#[derive(Debug)]
struct Built {
    key: BuildKey,
    hosts: Vec<(RouteHost, Prebuilt)>,
}

/// The prebuilt merged documents of the docs hosts.
#[derive(Debug)]
pub struct DocsCatalog {
    hosts: Vec<RouteHost>,
    max_bytes: usize,
    built: ArcSwapOption<Built>,
    builds: AtomicU64,
}

impl DocsCatalog {
    /// A catalogue of the docs hosts `hosts`, with nothing built yet.
    #[must_use]
    pub const fn new(hosts: Vec<RouteHost>) -> Self {
        Self {
            hosts,
            max_bytes: MAX_DOCUMENT_BYTES,
            built: ArcSwapOption::const_empty(),
            builds: AtomicU64::new(0),
        }
    }

    /// The same catalogue with a size cap of `max_bytes` instead of [`MAX_DOCUMENT_BYTES`].
    #[must_use]
    pub const fn capped(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Whether the catalogue has a docs host at all.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }

    /// Whether `host`, in lower case and without a port, is a docs host.
    #[must_use]
    pub fn serves(&self, host: &str) -> bool {
        self.hosts.iter().any(|docs| docs.as_str() == host)
    }

    /// How many times the documents were built.
    #[must_use]
    pub fn builds(&self) -> u64 {
        self.builds.load(Ordering::Acquire)
    }

    /// Builds the documents of every docs host from `snapshot` and swaps them in, unless the
    /// documents and the route table of `snapshot` are those of the set built last; whether it
    /// built.
    pub fn refresh(&self, snapshot: &dyn PolicySnapshot) -> bool {
        let key = BuildKey::of(snapshot);
        if self
            .built
            .load()
            .as_ref()
            .is_some_and(|built| built.key == key)
        {
            return false;
        }
        let documents = service_documents(snapshot);
        let hosts = self
            .hosts
            .iter()
            .map(|host| (host.clone(), self.build(snapshot, host, &documents)))
            .collect();
        self.built.store(Some(Arc::new(Built { key, hosts })));
        self.builds.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// The document of `host` as `snapshot` routes it.
    fn build(
        &self,
        snapshot: &dyn PolicySnapshot,
        host: &RouteHost,
        documents: &[ServiceDocument],
    ) -> Prebuilt {
        let coverage = |service: &ServiceName, method: HttpMethod, path: &str| {
            snapshot
                .route(host, method, path)
                .filter(|route| route.fields.service() == service)
                .map(access_of)
        };
        let merged = MergedDocumentAssembler::new(host.clone())
            .assemble(documents.iter().cloned(), &coverage);
        log_unresolved(host, &merged.unresolved_references);
        let body = serde_json::to_vec(&merged.document)
            .ok()
            .filter(|body| body.len() <= self.max_bytes);
        body.and_then(Ready::of).map_or_else(
            || {
                tracing::error!(
                    metric = "gateway_docs_unavailable",
                    host = %host,
                    max_bytes = self.max_bytes,
                    "the merged OpenAPI document is above the size cap and is not served"
                );
                Prebuilt::Unavailable
            },
            Prebuilt::Ready,
        )
    }

    /// The answer of `host` to the request `parts` for `target` decided on `snapshot`: the merged
    /// document as [`Self::answer`] gives it, or the viewer page or file; 405 for a method other
    /// than `GET` and `HEAD`.
    #[must_use]
    pub fn respond(
        &self,
        snapshot: &dyn PolicySnapshot,
        host: &str,
        target: &DocsPath,
        parts: &Parts,
    ) -> Response {
        let method = &parts.method;
        if method != Method::GET && method != Method::HEAD {
            return method_not_allowed();
        }
        match target {
            DocsPath::Document => self.answer(snapshot, host, method, &parts.headers),
            DocsPath::Page => viewer::page(method),
            DocsPath::Asset(file) => viewer::asset(file, method),
        }
    }

    /// The answer of `host` to a request for [`DOCUMENT_PATH`] decided on `snapshot`: the prebuilt
    /// document, 304 when `If-None-Match` names its `ETag`, 405 for a method other than `GET` and
    /// `HEAD`, and 503 `docs_unavailable` when no document of the snapshot can be served.
    #[must_use]
    pub fn answer(
        &self,
        snapshot: &dyn PolicySnapshot,
        host: &str,
        method: &Method,
        headers: &HeaderMap,
    ) -> Response {
        if method != Method::GET && method != Method::HEAD {
            return method_not_allowed();
        }
        let Some(built) = self
            .built
            .load_full()
            .filter(|built| built.key == BuildKey::of(snapshot))
        else {
            return unavailable(Some("The document of this policy version is being built."));
        };
        match built.hosts.iter().find(|(docs, _)| docs.as_str() == host) {
            Some((_, Prebuilt::Ready(ready))) => document(ready, method == Method::HEAD, headers),
            _ => unavailable(None),
        }
    }
}

/// Logs the references each service of the document of `host` left unresolved.
fn log_unresolved(host: &RouteHost, unresolved: &BTreeMap<ServiceName, BTreeSet<String>>) {
    for (service, references) in unresolved {
        warn_unresolved(host, service, references);
    }
}

/// Logs the references `service` left unresolved in the document of `host`.
fn warn_unresolved(host: &RouteHost, service: &ServiceName, references: &BTreeSet<String>) {
    tracing::warn!(
        host = %host,
        service = %service,
        references = ?references,
        "the OpenAPI document of a service holds references the merged document leaves unresolved"
    );
}

/// How a route exposes the operations it covers.
const fn access_of(route: &RouteState) -> OperationAccess {
    if route.fields.flags().anonymous() {
        OperationAccess::Anonymous
    } else {
        OperationAccess::Authenticated
    }
}

/// The published documents of `snapshot` that are JSON, in service order; a document that is not
/// is logged and left out.
fn service_documents(snapshot: &dyn PolicySnapshot) -> Vec<ServiceDocument> {
    snapshot
        .openapi_documents()
        .into_iter()
        .filter_map(|(service, document)| {
            serde_json::from_str(&document.text)
                .map_err(|_invalid| {
                    tracing::warn!(
                        service = %service,
                        "the published OpenAPI document of a service is not JSON and is left out"
                    );
                })
                .ok()
                .map(|document| ServiceDocument {
                    service: service.clone(),
                    document,
                })
        })
        .collect()
}

/// The strong `ETag` of `body`: the hex sha256 of the bytes, quoted.
fn etag_of(body: &[u8]) -> String {
    let hex: String = Sha256::digest(body)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    format!("\"{hex}\"")
}

/// Whether `If-None-Match` names `etag`, or any representation with `*`. The comparison is weak, as
/// RFC 9110 asks for `If-None-Match`.
fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

/// The document: 304 without a body when `If-None-Match` names its `ETag`, otherwise 200 with the
/// body, which a `HEAD` request receives without the bytes.
fn document(ready: &Ready, head: bool, headers: &HeaderMap) -> Response {
    let Ready { body, tag, etag } = ready;
    let mut response = if not_modified(headers, tag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut response = if head {
            Response::new(Body::empty())
        } else {
            Response::new(Body::from(body.clone()))
        };
        let answer = response.headers_mut();
        answer.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        answer.insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
        response
    };
    let answer = response.headers_mut();
    answer.insert(ETAG, etag.clone());
    answer.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// 503 `docs_unavailable`, with `Retry-After: 1` and `detail` while the document is being built.
fn unavailable(building: Option<&'static str>) -> Response {
    let detail = building.unwrap_or("The merged OpenAPI document of this host is not available.");
    let mut response = Problem {
        r#type: TYPE_DOCS_UNAVAILABLE,
        ..Problem::new(StatusCode::SERVICE_UNAVAILABLE).with_detail(detail)
    }
    .into_response();
    if building.is_some() {
        response
            .headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    }
    response
}

/// 405 with `Allow: GET, HEAD`.
fn method_not_allowed() -> Response {
    let mut response = Problem::new(StatusCode::METHOD_NOT_ALLOWED)
        .with_detail("The documentation is read with GET or HEAD.")
        .into_response();
    response
        .headers_mut()
        .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
    response
}

/// Starts the task that prebuilds the documents of `catalog` from the snapshot `view` publishes,
/// once at start and again after every version `versions` announces; a catalogue without a docs
/// host needs no task.
pub fn spawn_prebuild(
    tasks: &mut TaskSupervisor,
    catalog: &Arc<DocsCatalog>,
    view: Arc<dyn PolicyView>,
    versions: Arc<PolicyVersionBoard>,
) {
    if catalog.is_empty() {
        return;
    }
    let catalog = Arc::clone(catalog);
    tasks.spawn(PREBUILD_TASK, move |stopping| {
        prebuild(catalog, view, versions, stopping)
    });
}

/// The loop of the prebuild task: build from the published snapshot, then wait for a newer
/// version, the recheck interval or the stop flag.
pub async fn prebuild(
    catalog: Arc<DocsCatalog>,
    view: Arc<dyn PolicyView>,
    versions: Arc<PolicyVersionBoard>,
    mut stopping: watch::Receiver<bool>,
) {
    loop {
        let seen = refresh_published(&catalog, &view).await;
        let next = PolicyVersion::new(seen.value().saturating_add(1)).unwrap_or(seen);
        tokio::select! {
            _ = stopping.wait_for(|stop| *stop) => return,
            _ = versions.published_at_least(next) => {}
            () = tokio::time::sleep(RECHECK_INTERVAL) => {}
        }
    }
}

/// Builds from the published snapshot on a blocking thread; the version of that snapshot, or zero
/// when none is published.
async fn refresh_published(
    catalog: &Arc<DocsCatalog>,
    view: &Arc<dyn PolicyView>,
) -> PolicyVersion {
    let Some(snapshot) = view.current() else {
        return PolicyVersion::ZERO;
    };
    let version = snapshot.version();
    let catalog = Arc::clone(catalog);
    tokio::task::spawn_blocking(move || catalog.refresh(snapshot.as_ref()))
        .await
        .unwrap_or_default();
    version
}

#[cfg(test)]
mod tests;
