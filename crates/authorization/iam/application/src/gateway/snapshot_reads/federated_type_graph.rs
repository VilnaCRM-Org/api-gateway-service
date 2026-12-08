//! The federated type graph of the snapshot supergraph (ADR 0034, Story 5.2 of issue #27).
//!
//! A federated route is authorized against the supergraph its gateway applied: the types, the
//! return types, the possible types and the subgraphs that own each type and field, read from the
//! `@join__graph`, `@join__type` and `@join__field` directives the IAM printer writes. Parsing the
//! supergraph costs far more than a request may, so [`FederatedTypeGraphCache`] parses it once per
//! supergraph hash and shares the graph through an [`Arc`]; a snapshot that keeps its supergraph
//! keeps its graph.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use iam_domain::{
    ChunkId, GqlName, GraphQlCoordinate, GraphQlTypeGraph, InvalidSpec, PolicySnapshot,
    PublishedSupergraph, ServiceName,
};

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
type Slot = Arc<OnceLock<Option<Arc<FederatedTypeGraph>>>>;

/// The type graph of the latest supergraph hash asked about.
///
/// It holds one graph: a new hash replaces it, so the cache stays as small as one supergraph.
/// Readers of the same hash wait for the one parse and share its result; a supergraph that does
/// not parse is logged once and reads as no graph until a new supergraph is applied, so federated
/// requests are refused rather than authorized against another supergraph than the router's.
#[derive(Debug, Default)]
pub struct FederatedTypeGraphCache {
    current: Mutex<Option<(ChunkId, Slot)>>,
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
    /// The first read of a hash parses the supergraph, so a caller that reads it when a snapshot
    /// is applied keeps the parse off the request path.
    #[must_use]
    pub fn read(&self, snapshot: &dyn PolicySnapshot) -> Option<Arc<FederatedTypeGraph>> {
        let supergraph = snapshot.supergraph()?;
        self.slot(&supergraph.hash)
            .get_or_init(|| build(supergraph))
            .clone()
    }

    /// The slot of `hash`: the current one when the hash is the same, otherwise a new empty slot
    /// that replaces it.
    fn slot(&self, hash: &ChunkId) -> Slot {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((known, slot)) = current.as_ref()
            && known == hash
        {
            return Arc::clone(slot);
        }
        let slot = Slot::default();
        *current = Some((hash.clone(), Arc::clone(&slot)));
        slot
    }
}

/// The graph of `supergraph`, or `None` with a log entry when it does not make one.
fn build(supergraph: &PublishedSupergraph) -> Option<Arc<FederatedTypeGraph>> {
    FederatedTypeGraph::parse(supergraph.hash.clone(), &supergraph.text)
        .map(Arc::new)
        .map_err(|error| log_unreadable(&supergraph.hash, &error))
        .ok()
}

/// The values are computed before the macro: an expression inside the field list is evaluated
/// only when the event is enabled, so it stays out of the coverage of the tests that do not log.
fn log_unreadable(hash: &ChunkId, error: &InvalidSpec) {
    let hash = hash.as_str();
    tracing::error!(
        hash,
        %error,
        "the supergraph does not make a federated type graph; federated requests are refused until another supergraph is applied"
    );
}

#[cfg(test)]
mod tests;
