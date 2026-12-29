//! The federated type graph of the snapshot supergraph (ADR 0034, Story 5.2 of issue #27).
//!
//! A federated route is authorized against the supergraph its gateway applied: the types, the
//! return types, the possible types and the subgraphs that own each type and field, read from the
//! `@join__graph`, `@join__type` and `@join__field` directives the IAM printer writes. Parsing the
//! supergraph costs far more than a request may, so [`FederatedTypeGraphCache`] parses it once per
//! supergraph hash, off the request path (when a snapshot is applied, see
//! [`FederatedRequestAuthorizer::prepare`](crate::FederatedRequestAuthorizer::prepare)), and shares
//! the graph through an [`Arc`]; a snapshot that keeps its supergraph keeps its graph.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use iam_domain::{
    ChunkId, GqlName, GraphQlCoordinate, GraphQlTypeGraph, InvalidSpec, PolicySnapshot, ServiceName,
};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::sync::OnceCell;

mod supergraph_reader;

/// What the supergraph says about one field: the type it returns, as written (`[Project!]!`), the
/// subgraphs that resolve it, in name order, and whether the router plans it across graphs.
///
/// It also holds the arguments the field defines. Fields share the text of equal return types and the list of equal owner sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederatedField {
    return_type: Arc<str>,
    owners: Arc<[ServiceName]>,
    federation_hints: bool,
    arguments: Arc<[FederatedArgument]>,
}

/// One argument a field of the supergraph defines: its name, its type as printed (`[ID!]!`) and
/// whether it has a default value (QA-2 of issue #27).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederatedArgument {
    name: String,
    type_text: Arc<str>,
    has_default: bool,
}

impl FederatedArgument {
    /// The name of the argument.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The type of the argument, as printed, list and non-null wrappers included.
    #[must_use]
    pub fn type_text(&self) -> &str {
        &self.type_text
    }

    /// Whether every selection of the field must give it: its type is non-null and it has no
    /// default value.
    #[must_use]
    pub fn is_required(&self) -> bool {
        !self.has_default && self.type_text.ends_with('!')
    }
}

impl FederatedField {
    /// The type the field returns, list and non-null wrappers included.
    #[must_use]
    pub fn return_type(&self) -> &str {
        &self.return_type
    }

    /// The subgraphs that resolve the field, in name order: the graphs of its `@join__field`
    /// directives that do not mark it external or overridden, or else every graph of the
    /// `@join__type` directives of its type.
    #[must_use]
    pub fn owners(&self) -> &[ServiceName] {
        &self.owners
    }

    /// Whether one of its `@join__field` directives carries `requires`, `provides`, `external`,
    /// `override`, `overrideLabel` or `usedOverridden`: the router may then fetch from, or for,
    /// another graph than its owners (Story 8.5 of issue #27).
    #[must_use]
    pub const fn has_federation_hints(&self) -> bool {
        self.federation_hints
    }

    /// The arguments the field defines, in the order of the supergraph.
    #[must_use]
    pub fn arguments(&self) -> &[FederatedArgument] {
        &self.arguments
    }
}

/// The type graph of one supergraph with the owners of its types and fields.
#[derive(Debug)]
pub struct FederatedTypeGraph {
    hash: ChunkId,
    types: GraphQlTypeGraph,
    fields: HashMap<GraphQlCoordinate, FederatedField>,
    type_owners: HashMap<GqlName, Arc<[ServiceName]>>,
    subgraphs: Vec<ServiceName>,
}

impl FederatedTypeGraph {
    /// Reads the graph of the supergraph SDL `sdl`, whose hash is `hash`.
    ///
    /// # Errors
    ///
    /// [`InvalidSpec::Malformed`] when the SDL does not parse, nests too deep, names a type or a
    /// field that no coordinate can hold, or names a graph that `join__Graph` does not define or
    /// that names no service; the errors of [`GraphQlTypeGraph::new`] past its limits or for a
    /// field defined twice.
    pub fn parse(hash: ChunkId, sdl: &str) -> Result<Self, InvalidSpec> {
        let parts = supergraph_reader::read(sdl)?;
        Ok(Self {
            hash,
            types: parts.types,
            fields: parts.fields,
            type_owners: parts.type_owners,
            subgraphs: parts.subgraphs,
        })
    }

    /// The hash of the supergraph the graph was read from.
    #[must_use]
    pub const fn hash(&self) -> &ChunkId {
        &self.hash
    }

    /// The fields and possible types, in the form the document analyzer reads.
    #[must_use]
    pub const fn types(&self) -> &GraphQlTypeGraph {
        &self.types
    }

    /// The field at `coordinate`, when the supergraph defines it.
    #[must_use]
    pub fn field(&self, coordinate: &GraphQlCoordinate) -> Option<&FederatedField> {
        self.fields.get(coordinate)
    }

    /// The subgraphs whose `@join__type` directives name the object, interface or union type
    /// `type_name`, in name order; empty for any other name.
    #[must_use]
    pub fn type_owners(&self, type_name: &GqlName) -> &[ServiceName] {
        self.type_owners.get(type_name).map_or(&[], |owners| owners)
    }

    /// Every subgraph that `join__Graph` defines, in name order.
    #[must_use]
    pub fn subgraphs(&self) -> &[ServiceName] {
        &self.subgraphs
    }
}

/// The graph of one supergraph hash, read at most once; `None` inside when it does not parse.
type Slot = Arc<OnceCell<Option<Arc<FederatedTypeGraph>>>>;

/// How many supergraph hashes the cache keeps: the current one and the one before it, which
/// requests that still hold the previous snapshot ask for.
const KEPT_HASHES: usize = 2;

/// The lookups of the cache, by `outcome`: `hit` (the graph was built) or `miss` (the lookup
/// built the graph or waited for the build that was running; NFR-18).
const LOOKUPS_METRIC: &str = "iam_gateway_federated_type_graph_lookups_total";

/// The supergraph parses of the cache, by `outcome`: `built` or `unreadable` (NFR-18).
const BUILDS_METRIC: &str = "iam_gateway_federated_type_graph_builds_total";

/// The type graphs of the latest two supergraph hashes asked about.
///
/// A new hash pushes the oldest one out, and a hash asked about again becomes the latest, so the
/// requests that still hold the previous snapshot while a new one is applied never evict the graph
/// of the new supergraph, and the two graphs never replace each other. Readers of the same hash
/// share the one parse, which runs on a blocking thread so that no request worker waits on it and
/// goes on even when the request that started it is dropped; a supergraph that does not parse is
/// logged once and reads as no graph until a new supergraph is applied, so federated requests are
/// refused rather than authorized against another supergraph than the router's.
#[derive(Debug, Default)]
pub struct FederatedTypeGraphCache {
    recent: Mutex<Vec<(ChunkId, Slot)>>,
}

impl FederatedTypeGraphCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The type graph of the supergraph of `snapshot`; `None` when the snapshot holds no
    /// supergraph or its supergraph does not make a graph.
    ///
    /// A graph that was built is returned at once. The first read of a hash parses the
    /// supergraph on a blocking thread and waits for it without holding a worker, so a caller
    /// that reads it when a snapshot is applied keeps the parse off the request path.
    pub async fn read(&self, snapshot: &dyn PolicySnapshot) -> Option<Arc<FederatedTypeGraph>> {
        let supergraph = snapshot.supergraph()?;
        let slot = self.slot(&supergraph.hash);
        if let Some(built) = slot.get() {
            looked_up("hit");
            return built.clone();
        }
        looked_up("miss");
        let source = (supergraph.hash.clone(), Arc::clone(&supergraph.text));
        tokio::spawn(async move { slot.get_or_init(|| build(source)).await.clone() })
            .await
            .unwrap_or(None)
    }

    /// The slot of `hash`, made the latest; a new empty slot when the hash is not kept, which
    /// pushes the oldest hash out.
    fn slot(&self, hash: &ChunkId) -> Slot {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = recent
            .iter()
            .position(|(known, _)| known == hash)
            .map_or_else(|| (hash.clone(), Slot::default()), |at| recent.remove(at));
        let slot = Arc::clone(&entry.1);
        recent.insert(0, entry);
        recent.truncate(KEPT_HASHES);
        slot
    }
}

/// The graph of the supergraph `hash` with the text `text`, parsed on a blocking thread, or
/// `None` with a log entry when it does not make one.
async fn build((hash, text): (ChunkId, Arc<str>)) -> Option<Arc<FederatedTypeGraph>> {
    let parsing = hash.clone();
    let task = tokio::task::spawn_blocking(move || FederatedTypeGraph::parse(parsing, &text));
    let parsed = task.await.ok()?;
    let graph = parsed
        .map(Arc::new)
        .map_err(|error| log_unreadable(&hash, &error))
        .ok();
    built(if graph.is_some() {
        "built"
    } else {
        "unreadable"
    });
    graph
}

/// The metric event of one lookup with its `outcome`.
fn looked_up(outcome: &'static str) {
    tracing::info!(target: "metrics", metric = LOOKUPS_METRIC, outcome);
}

/// The metric event of one parse with its `outcome`.
fn built(outcome: &'static str) {
    tracing::info!(target: "metrics", metric = BUILDS_METRIC, outcome);
}

/// The values are computed before the macro: an expression inside the field list is evaluated
/// only when the event is enabled, so it stays out of the coverage of the tests that do not log.
fn log_unreadable(hash: &ChunkId, error: &InvalidSpec) {
    let hash = hash.as_str();
    let message = "the supergraph does not make a federated type graph; federated requests are refused until another supergraph is applied";
    let failure = DependencyFailure::caused_by("supergraph.parse", Dependency::Process, error)
        .or_kind(ErrorKind::InvalidData);
    log_failure!(ERROR, failure, message; hash);
}

#[cfg(test)]
mod tests;
