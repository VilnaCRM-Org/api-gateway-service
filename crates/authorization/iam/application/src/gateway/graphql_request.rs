//! The analysis of the GraphQL documents of one request (Story 10.8, FR-8, FR-60).
//!
//! The composition root decodes the envelope of the body into [`GraphQlOperation`]s. The
//! [`GraphQlRequestAnalyzer`] turns them into the coordinates they select, against the type graphs
//! of the catalogue of the route's service: a document that was analysed before under the same
//! catalogue epoch (version, log epoch and digest) comes from the [`DocumentCache`]; one that was not is charged to the parse
//! budget of the subject and parsed, on the request worker up to
//! [`BLOCKING_THRESHOLD_BYTES`] and on the bounded blocking pool above it, so that a large
//! document never holds a request worker.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iam_domain::{
    AnalyzedDocument, DecisionReason, DocumentCache, DocumentKey, DocumentLimits, DocumentRefusal,
    GraphQlTarget, ServiceCatalog, ServiceName,
};
use tokio::time::Instant;

use super::snapshot_reads::FederatedTypeGraph;
use crate::graphql::document_analyzer::{AsyncGraphQlDocumentAnalyzer, selects_subscription};
use crate::required_key_resolver::{analyze_versions, refusal_reason};

/// The size above which a document is parsed on the blocking pool: 8 KB.
pub const BLOCKING_THRESHOLD_BYTES: usize = 8 * 1024;

/// The root type of the subscriptions of a supergraph, whatever a subgraph calls it.
const SUBSCRIPTION_ROOT: &str = "Subscription";

/// The most operations of one batch.
pub const MAX_BATCH_OPERATIONS: usize = 10;

/// The length of the window of the parse budget.
const BUDGET_WINDOW: Duration = Duration::from_secs(1);

/// The number of subjects after which the budget drops the windows that have ended.
const PRUNE_ABOVE: usize = 4_096;

/// One operation of a GraphQL request, as the envelope decoder read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlOperation {
    /// The document text.
    pub document: String,
    /// The `operationName` member, when the request names one.
    pub operation_name: Option<String>,
}

/// What a subject may spend on parsing per second (CONFIG).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseBudgetSettings {
    /// The cache misses a subject may cause per second.
    pub misses_per_second: u32,
    /// The bytes of document text a subject may have parsed per second.
    pub bytes_per_second: u64,
}

impl Default for ParseBudgetSettings {
    fn default() -> Self {
        Self {
            misses_per_second: 20,
            bytes_per_second: 1_048_576,
        }
    }
}

/// The spending of one subject in its current window.
#[derive(Debug, Clone, Copy)]
struct Window {
    started: Instant,
    misses: u32,
    bytes: u64,
}

impl Window {
    const fn opened(now: Instant) -> Self {
        Self {
            started: now,
            misses: 0,
            bytes: 0,
        }
    }

    fn ended(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started) >= BUDGET_WINDOW
    }
}

/// The per-subject budget of cache misses and parsed bytes, in fixed windows of one second on the
/// tokio clock, so paused time controls it.
#[derive(Debug)]
pub struct ParseBudget {
    settings: ParseBudgetSettings,
    windows: Mutex<HashMap<String, Window>>,
}

impl ParseBudget {
    /// A budget with `settings` and every subject unspent.
    #[must_use]
    pub fn new(settings: ParseBudgetSettings) -> Self {
        Self {
            settings,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// Charges one miss of `bytes` to `subject`; `false` when that would pass either limit, in which
    /// case nothing is charged.
    pub fn charge(&self, subject: &str, bytes: usize) -> bool {
        let now = Instant::now();
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
        spend(&mut windows, self.settings, (subject, bytes), now)
    }
}

/// Charges one miss of `bytes` to the window of `subject` at `now`, in a window of its own once the
/// previous one has ended.
fn spend(
    windows: &mut HashMap<String, Window>,
    settings: ParseBudgetSettings,
    (subject, bytes): (&str, u64),
    now: Instant,
) -> bool {
    if windows.len() >= PRUNE_ABOVE {
        windows.retain(|_, window| !window.ended(now));
    }
    let window = windows
        .entry(subject.to_owned())
        .or_insert_with(|| Window::opened(now));
    if window.ended(now) {
        *window = Window::opened(now);
    }
    let misses = window.misses.saturating_add(1);
    let spent = window.bytes.saturating_add(bytes);
    if misses > settings.misses_per_second || spent > settings.bytes_per_second {
        return false;
    }
    window.misses = misses;
    window.bytes = spent;
    true
}

/// Where a document was parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseSite {
    /// On the request worker, inline.
    Worker,
    /// On the bounded blocking pool.
    BlockingPool,
}

/// A hook that sees every parse; tests use it to prove where a document was parsed.
pub trait ParseObserver: std::fmt::Debug + Send + Sync {
    /// A document of `bytes` bytes is being parsed at `site`; the call runs on the thread that
    /// parses.
    fn parsed(&self, site: ParseSite, bytes: usize);
}

/// The type graphs a document is analysed against, with the service and the epoch its analysis is
/// cached under.
#[derive(Debug, Clone)]
pub(crate) enum AnalysisSchema {
    /// The active GraphQL versions of the catalogue of a service.
    Catalog(ServiceCatalog),
    /// The supergraph of a federated route (ADR 0034): the route's service and the graph of the
    /// snapshot's supergraph, whose hash keys the analyses (Story 5.4 of issue #27).
    Supergraph {
        /// The catalogue service of the federated route.
        service: ServiceName,
        /// The federated type graph of the snapshot's supergraph.
        graph: Arc<FederatedTypeGraph>,
    },
}

impl AnalysisSchema {
    const fn service(&self) -> &ServiceName {
        match self {
            Self::Catalog(catalog) => catalog.service(),
            Self::Supergraph { service, .. } => service,
        }
    }

    /// The cache key of `operation`: under the catalogue's epoch, or under the hash of the
    /// supergraph, which alone makes the federated type graph.
    fn key(&self, operation: &GraphQlOperation) -> DocumentKey {
        let name = operation.operation_name.as_deref();
        match self {
            Self::Catalog(catalog) => {
                DocumentKey::in_epoch(&operation.document, name, &catalog.epoch())
            }
            Self::Supergraph { graph, .. } => {
                DocumentKey::in_supergraph(&operation.document, name, graph.hash())
            }
        }
    }

    /// Whether the documents may be served on the route: a federated route serves no
    /// subscription (Story 5.4 of issue #27), because a federated operation is forwarded to the
    /// router as one request and opens no stream that the gateway could decide again after a
    /// revocation, as the subscriptions of a GraphQL route are (Story 11.3).
    fn serves(&self, document: &AnalyzedDocument) -> bool {
        match self {
            Self::Catalog(_) => true,
            Self::Supergraph { .. } => !document
                .coordinates()
                .iter()
                .any(|(coordinate, _flags)| coordinate.type_name().as_str() == SUBSCRIPTION_ROOT),
        }
    }

    /// The reason a document that no graph accepts, or that selects nothing to authorize, is
    /// refused for. On a federated route any subscription that parses and is the operation the
    /// request runs is an unknown operation, as one the supergraph defines is ([`Self::serves`]):
    /// also one the supergraph has no subscription root for, one that selects only `__typename`,
    /// and one past a document limit, whose refusal would otherwise answer `permission_missing`
    /// (QA-5 of issue #27). Every other refusal stands, so text that does not parse, nests past
    /// the parser bound or names no single operation stays malformed or over a limit.
    fn refusal(&self, target: &GraphQlTarget, reason: DecisionReason) -> DecisionReason {
        match self {
            Self::Supergraph { .. }
                if matches!(
                    reason,
                    DecisionReason::MalformedOperation | DecisionReason::LimitsExceeded
                ) && selects_subscription(target.document(), target.operation_name()) =>
            {
                DecisionReason::UnknownOperation
            }
            Self::Catalog(_) | Self::Supergraph { .. } => reason,
        }
    }

    /// The analyses of `target` against the type graphs of the schema and the refusals of the
    /// graphs that refuse it. Only the analysis of a supergraph records what the router's
    /// validation still needs, which only the router bypass of a federated route reads (FR-26,
    /// NFR-20).
    fn analyze(&self, target: &GraphQlTarget) -> (Vec<AnalyzedDocument>, Vec<DocumentRefusal>) {
        match self {
            Self::Catalog(catalog) => analyze_versions(target, catalog.type_graphs()),
            Self::Supergraph { graph, .. } => {
                match AsyncGraphQlDocumentAnalyzer::analyze_federated(
                    target.document(),
                    target.operation_name(),
                    graph.types(),
                    &DocumentLimits::decision_api(),
                ) {
                    Ok(analyzed) => (vec![analyzed], Vec::new()),
                    Err(refusal) => (Vec::new(), vec![refusal]),
                }
            }
        }
    }
}

/// What analysing the operations of a request found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Analysis {
    /// The coordinates of every operation, merged.
    Analyzed(AnalyzedDocument),
    /// A document cannot be authorized; the reason is the one the denial carries.
    Refused(DecisionReason),
    /// The subject is over its parse budget.
    RateLimited,
    /// The analysis could not run to its end.
    Unavailable,
}

/// Who pays for parsing a document that the cache does not hold.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Charge<'subject> {
    /// The subject of a request: the parse is charged to its budget and the analysis is cached.
    Subject(&'subject str),
    /// The background precompute of the plans of trusted documents (Story 8.2 of issue #27): no
    /// subject caused it, so no budget is charged, and the analysis bypasses the document cache,
    /// whose entries stay those of requests; the plan cache keeps what the analysis was for.
    Background,
}

/// Analyses the documents of a request, caches the result and bounds the work a subject may cause.
#[derive(Debug)]
pub struct GraphQlRequestAnalyzer {
    cache: Arc<dyn DocumentCache>,
    budget: ParseBudget,
    observer: Option<Arc<dyn ParseObserver>>,
    lookups: AtomicU64,
    hits: AtomicU64,
}

impl GraphQlRequestAnalyzer {
    /// An analyzer over `cache` that spends the budget of `settings`.
    #[must_use]
    pub fn new(cache: Arc<dyn DocumentCache>, settings: ParseBudgetSettings) -> Self {
        Self {
            cache,
            budget: ParseBudget::new(settings),
            observer: None,
            lookups: AtomicU64::new(0),
            hits: AtomicU64::new(0),
        }
    }

    /// The same analyzer reporting every parse to `observer`.
    #[must_use]
    pub fn with_observer(mut self, observer: Arc<dyn ParseObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Analyses `operations` against the type graphs of `catalog` for `subject`.
    pub async fn analyze(
        &self,
        catalog: &ServiceCatalog,
        subject: &str,
        operations: &[GraphQlOperation],
    ) -> Analysis {
        self.analyze_in(
            &AnalysisSchema::Catalog(catalog.clone()),
            subject,
            operations,
        )
        .await
    }

    /// Analyses `operations` against the type graphs of `schema` for `subject`, under the same
    /// cache, parse budget and document limits as [`Self::analyze`].
    pub(crate) async fn analyze_in(
        &self,
        schema: &AnalysisSchema,
        subject: &str,
        operations: &[GraphQlOperation],
    ) -> Analysis {
        self.analyze_charged(schema, Charge::Subject(subject), operations)
            .await
    }

    /// Analyses `operations` against the type graphs of `schema`, with the parses paid as `charge`
    /// tells.
    pub(crate) async fn analyze_charged(
        &self,
        schema: &AnalysisSchema,
        charge: Charge<'_>,
        operations: &[GraphQlOperation],
    ) -> Analysis {
        if operations.is_empty() {
            return Analysis::Refused(DecisionReason::MalformedOperation);
        }
        let mut merged = AnalyzedDocument::default();
        for operation in operations {
            match self.analyze_one(schema, charge, operation).await {
                Analysis::Analyzed(analyzed) => merged = merged.merged(&analyzed),
                refused
                @ (Analysis::Refused(_) | Analysis::RateLimited | Analysis::Unavailable) => {
                    return refused;
                }
            }
        }
        if !schema.serves(&merged) {
            return Analysis::Refused(DecisionReason::UnknownOperation);
        }
        Analysis::Analyzed(merged)
    }

    async fn analyze_one(
        &self,
        schema: &AnalysisSchema,
        charge: Charge<'_>,
        operation: &GraphQlOperation,
    ) -> Analysis {
        let Charge::Subject(subject) = charge else {
            return self
                .parsed(schema, operation)
                .await
                .map_or_else(std::convert::identity, Analysis::Analyzed);
        };
        let service = schema.service();
        let key = schema.key(operation);
        if let Some(found) = self.cache.get(service, key, &operation.document) {
            self.looked_up(true);
            return Analysis::Analyzed(found);
        }
        self.looked_up(false);
        if !self.budget.charge(subject, operation.document.len()) {
            return Analysis::RateLimited;
        }
        match self.parsed(schema, operation).await {
            Ok(analyzed) => {
                self.cache
                    .insert(service, key, &operation.document, analyzed.clone());
                Analysis::Analyzed(analyzed)
            }
            Err(stopped) => stopped,
        }
    }

    /// The analysis of a fresh parse of `operation`, or the answer that stops the request.
    async fn parsed(
        &self,
        schema: &AnalysisSchema,
        operation: &GraphQlOperation,
    ) -> Result<AnalyzedDocument, Analysis> {
        match self.parse(schema, operation).await {
            Some(Ok(analyzed)) => Ok(analyzed),
            Some(Err(reason)) => Err(Analysis::Refused(reason)),
            None => Err(Analysis::Unavailable),
        }
    }

    /// Parses the document where its size says; `None` when the blocking task did not finish.
    async fn parse(
        &self,
        schema: &AnalysisSchema,
        operation: &GraphQlOperation,
    ) -> Option<Result<AnalyzedDocument, DecisionReason>> {
        let target =
            GraphQlTarget::new(operation.document.clone(), operation.operation_name.clone());
        let bytes = operation.document.len();
        let observer = self.observer.clone();
        if bytes <= BLOCKING_THRESHOLD_BYTES {
            observe(observer.as_ref(), ParseSite::Worker, bytes);
            return Some(resolve(&target, schema));
        }
        let schema = schema.clone();
        tokio::task::spawn_blocking(move || {
            observe(observer.as_ref(), ParseSite::BlockingPool, bytes);
            resolve(&target, &schema)
        })
        .await
        .ok()
    }

    /// Counts one cache lookup and emits the metric event `graphql_document_cache_hit_ratio`.
    fn looked_up(&self, hit: bool) {
        let lookups = self
            .lookups
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let hits = self.hits.fetch_add(u64::from(hit), Ordering::Relaxed);
        let hits = hits.saturating_add(u64::from(hit));
        emit_hit_ratio(hits, lookups);
    }
}

/// The metric event `graphql_document_cache_hit_ratio`.
fn emit_hit_ratio(hits: u64, lookups: u64) {
    let value = ratio(hits, lookups);
    tracing::info!(
        target: "metrics",
        metric = "graphql_document_cache_hit_ratio",
        value,
    );
}

fn observe(observer: Option<&Arc<dyn ParseObserver>>, site: ParseSite, bytes: usize) {
    if let Some(observer) = observer {
        observer.parsed(site, bytes);
    }
}

/// `hits` over `lookups`, both scaled down together until they fit an `f64` conversion exactly.
fn ratio(hits: u64, lookups: u64) -> f64 {
    let (mut hits, mut lookups) = (hits, lookups);
    while lookups > u64::from(u32::MAX) {
        hits >>= 1;
        lookups >>= 1;
    }
    let hits = u32::try_from(hits).unwrap_or(u32::MAX);
    let lookups = u32::try_from(lookups).unwrap_or(u32::MAX);
    if lookups == 0 {
        0.0
    } else {
        f64::from(hits) / f64::from(lookups)
    }
}

/// A document that selects at least one coordinate or is an introspection query; any other
/// document, `{ __typename }` for one, has nothing to authorize.
fn usable(analyzed: &AnalyzedDocument) -> bool {
    !analyzed.coordinates().is_empty() || analyzed.introspection()
}

/// Analyses `target` against every graph of `schema` (the active versions of a catalogue, or one
/// supergraph) and merges what the graphs that accept it found; the reason of the refusal when none
/// accepts it or what they found is not `usable`.
fn resolve(
    target: &GraphQlTarget,
    schema: &AnalysisSchema,
) -> Result<AnalyzedDocument, DecisionReason> {
    let (resolved, refusals) = schema.analyze(target);
    if resolved.is_empty() {
        return Err(schema.refusal(target, refusal_reason(&refusals)));
    }
    let merged = resolved
        .iter()
        .fold(AnalyzedDocument::default(), |merged, analyzed| {
            merged.merged(analyzed)
        });
    if !usable(&merged) {
        return Err(schema.refusal(target, DecisionReason::MalformedOperation));
    }
    Ok(merged)
}

#[cfg(test)]
mod tests;
