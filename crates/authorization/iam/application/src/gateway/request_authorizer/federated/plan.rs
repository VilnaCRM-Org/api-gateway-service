//! The authorization plan of a federated operation (Story 8.1 of issue #27, FR-25, NFR-18).
//!
//! A [`FederatedAuthorizationPlan`] is what the documents of one request need from the supergraph
//! they were analysed against: the keys `gql:{owner}:{Type}.{field}` of every owner of every
//! selected coordinate, the introspection key of every subgraph for an introspection query, the
//! root fields that `iam` owns, and for each key the catalogue entries whose marks it carries. It
//! depends on the documents, the selected operation names and the supergraph alone: the analysis
//! reads no variable, so a field under `@include` or `@skip` is always counted, and two requests
//! that differ only in their variables share one plan that requires the keys of every field. That
//! makes the plan cacheable under the operation and the supergraph hash ([`FederatedPlanCache`]).
//!
//! The marks of the catalogues are not part of what is cached under that key: a catalogue can
//! change without a new supergraph. The plan resolves them against the snapshot of a request and
//! keeps the result for that snapshot only, held by identity: the snapshot of a policy version is
//! immutable, so every request on it reuses the resolution and checks only the subject's grants,
//! and the first request on a newer snapshot resolves the marks again. A held snapshot is never
//! kept alive, and its allocation is never reused while the plan points at it, so a newer snapshot
//! can never be taken for the held one.
//!
//! A plan also says whether one subgraph can answer the operation without the router (Story 8.5):
//! the owner is decided with the plan, and its binding to a gateway upstream is read from the
//! snapshot of each request, because a binding can change without a new supergraph ([`bypass`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, PoisonError, RwLock, Weak};

use iam_domain::{
    AnalyzedDocument, CatalogueEntryState, ChunkId, GqlCoordinate, GraphQlCoordinate,
    PermissionFlags, PermissionKey, PolicySnapshot, RequiredKey, ServiceName,
};

use self::bypass::BypassOwner;
pub use self::bypass::BypassTarget;
use super::super::graphql::ROOT_TYPES;
use crate::gateway::graphql_request::GraphQlOperation;
use crate::gateway::snapshot_reads::{FederatedField, FederatedTypeGraph, entry_flags};

mod bypass;

/// The plans of the federated operations, by operation and supergraph hash.
///
/// The operation is the documents of a request with their selected operation names, in order; a
/// cache keys them by a digest of that text. A plan holds no decision and no grant, so a change of
/// policy needs no invalidation, and a new supergraph is a new key. The cache is a pure in-memory
/// structure, so the port is synchronous.
pub trait FederatedPlanCache: std::fmt::Debug + Send + Sync {
    /// The plan stored for `operations` under the supergraph `supergraph`.
    fn get(
        &self,
        operations: &[GraphQlOperation],
        supergraph: &ChunkId,
    ) -> Option<Arc<FederatedAuthorizationPlan>>;

    /// Whether a plan is stored for `operations` under the supergraph `supergraph`, without
    /// counting as a lookup or making the plan more recently used: the precompute of the plans of
    /// trusted documents asks it, never a request (Story 8.2 of issue #27).
    fn contains(&self, operations: &[GraphQlOperation], supergraph: &ChunkId) -> bool;

    /// Stores the plan of `operations` under the supergraph `supergraph`.
    fn insert(
        &self,
        operations: &[GraphQlOperation],
        supergraph: &ChunkId,
        plan: Arc<FederatedAuthorizationPlan>,
    );
}

/// What a federated operation needs, computed once per operation and supergraph.
///
/// A plan whose documents select a field that no subgraph owns, a field of an interface or a union
/// that one of its possible types lacks or that only `iam` owns there, or nothing at all, is
/// refused: every request with it is an unknown operation.
#[derive(Debug)]
pub struct FederatedAuthorizationPlan {
    planned: Option<Planned>,
    bypass: Option<BypassOwner>,
    resolved: RwLock<Option<Resolved>>,
}

/// The keys and the IAM root fields of a plan that is not refused.
#[derive(Debug, Default)]
struct Planned {
    coordinates: Vec<PlannedCoordinate>,
    introspection: Vec<PermissionKey>,
    iam_roots: Vec<String>,
}

/// What one selected coordinate needs: the key of each owner but `iam` with that owner's own
/// catalogue entry, and the entries every one of those keys also takes its marks from, stored
/// once for all of them: those of `iam` for the same field and, for an interface or a union, of
/// every owner of the same field of every possible type, each `(owner, key)` once.
#[derive(Debug)]
struct PlannedCoordinate {
    flags: PermissionFlags,
    owners: Vec<(PermissionKey, MarkSource)>,
    shared: Vec<MarkSource>,
}

impl PlannedCoordinate {
    /// The approximate bytes it holds.
    fn weight(&self) -> usize {
        let owners = self.owners.iter().map(|(_key, own)| {
            size_of::<(PermissionKey, MarkSource)>().saturating_add(own.weight())
        });
        let shared = self.shared.iter().map(MarkSource::weight);
        owners
            .chain(shared)
            .fold(size_of::<Self>(), usize::saturating_add)
    }
}

/// The catalogue entries of `owner` for `key`; a request on a snapshot whose catalogue has none is
/// an unknown operation when the source is `required`.
#[derive(Debug)]
struct MarkSource {
    owner: ServiceName,
    key: String,
    required: bool,
}

impl MarkSource {
    fn of(owner: &ServiceName, coordinate: &GraphQlCoordinate) -> Self {
        Self {
            owner: owner.clone(),
            key: coordinate.permission_key(owner).to_string(),
            required: !owner.is_iam(),
        }
    }

    /// The approximate bytes it holds: itself, the owner's name and the key text, which is also
    /// the text of the key it stands for.
    fn weight(&self) -> usize {
        size_of::<Self>()
            .saturating_add(self.owner.as_str().len())
            .saturating_add(self.key.len().saturating_mul(2))
    }
}

/// The keys of a plan with the marks of one snapshot; `None` inside when a required entry is
/// missing from it.
#[derive(Debug, Clone)]
struct Resolved {
    snapshot: Weak<dyn PolicySnapshot>,
    required: Option<Arc<[RequiredKey]>>,
}

impl Resolved {
    fn holds(&self, snapshot: &Arc<dyn PolicySnapshot>) -> bool {
        std::ptr::addr_eq(self.snapshot.as_ptr(), Arc::as_ptr(snapshot))
    }
}

impl FederatedAuthorizationPlan {
    /// The plan of `document`, analysed against `graph`.
    #[must_use]
    pub fn of(graph: &FederatedTypeGraph, document: &AnalyzedDocument) -> Self {
        let planned = Planned::of(graph, document);
        let bypass = planned
            .as_ref()
            .and_then(|_planned| BypassOwner::of(graph, document));
        Self {
            planned,
            bypass,
            resolved: RwLock::new(None),
        }
    }

    /// Whether every request with this plan is an unknown operation.
    #[must_use]
    pub const fn is_refused(&self) -> bool {
        self.planned.is_none()
    }

    /// The keys the plan requires, in order: each owner's key of each selected coordinate, then
    /// the introspection keys; empty for a refused plan.
    #[must_use]
    pub fn keys(&self) -> Vec<&PermissionKey> {
        self.planned.iter().flat_map(Planned::keys).collect()
    }

    /// The `{Type}.{field}` texts of the root fields that `iam` owns, which the IAM access guard
    /// decides; empty for a refused plan.
    #[must_use]
    pub fn iam_root_fields(&self) -> &[String] {
        self.planned
            .as_ref()
            .map_or(&[], |planned| planned.iam_roots.as_slice())
    }

    /// The subgraph that can answer every request with this plan alone, without the router; none
    /// for a refused plan and whenever the router is needed. It depends on the supergraph alone.
    #[must_use]
    pub fn bypass_owner(&self) -> Option<&ServiceName> {
        self.bypass.as_ref().map(BypassOwner::owner)
    }

    /// The bypass target of a request on `snapshot`: the [`Self::bypass_owner`] with the upstream
    /// and the path that the supergraph manifest of `snapshot` binds it to; none when the plan has
    /// no bypass owner, the owner is unbound or `snapshot` holds another supergraph. The binding
    /// is read on every call and never kept, because a binding can change without a new
    /// supergraph hash and so without a new plan. Deciding only: forwarding is Story 8.6.
    #[must_use]
    pub fn bypass_target(&self, snapshot: &dyn PolicySnapshot) -> Option<BypassTarget> {
        self.bypass.as_ref()?.target(snapshot)
    }

    /// The number of catalogue entries the plan reads the marks of: per selected coordinate, one
    /// per owner and each entry behind the field once, however many owners share it.
    #[must_use]
    pub fn mark_source_count(&self) -> usize {
        self.planned.as_ref().map_or(0, |planned| {
            planned
                .coordinates
                .iter()
                .map(|coordinate| {
                    coordinate
                        .owners
                        .len()
                        .saturating_add(coordinate.shared.len())
                })
                .sum()
        })
    }

    /// The approximate bytes the plan holds: its keys, mark sources and texts, which bound a
    /// cache of plans by weight.
    #[must_use]
    pub fn weight(&self) -> usize {
        self.planned
            .as_ref()
            .map_or(0, Planned::weight)
            .saturating_add(self.bypass.as_ref().map_or(0, BypassOwner::weight))
            .saturating_add(size_of::<Self>())
    }

    /// Whether the plan needs a key besides the IAM root fields.
    pub(super) fn needs_keys(&self) -> bool {
        self.planned
            .as_ref()
            .is_some_and(|planned| planned.keys().next().is_some())
    }

    /// The required keys with the marks of `snapshot`, each with the flags of the documents made
    /// at least as restrictive as those marks; `None` for a refused plan or when a required
    /// catalogue entry is missing. The result is kept for `snapshot`, so later requests on it
    /// read no catalogue.
    pub(super) fn required(
        &self,
        snapshot: &Arc<dyn PolicySnapshot>,
    ) -> Option<Arc<[RequiredKey]>> {
        let planned = self.planned.as_ref()?;
        if let Some(resolved) = self.held(snapshot) {
            return resolved.required;
        }
        let required = planned.resolve(snapshot.as_ref());
        let resolved = Resolved {
            snapshot: Arc::downgrade(snapshot),
            required: required.clone(),
        };
        *self
            .resolved
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(resolved);
        required
    }

    /// The resolution kept for `snapshot`, when it is the one held.
    fn held(&self, snapshot: &Arc<dyn PolicySnapshot>) -> Option<Resolved> {
        let resolved = self.resolved.read().unwrap_or_else(PoisonError::into_inner);
        resolved
            .as_ref()
            .filter(|resolved| resolved.holds(snapshot))
            .cloned()
    }
}

impl Planned {
    /// The plan of `document` over `graph`; `None` when it is refused.
    fn of(graph: &FederatedTypeGraph, document: &AnalyzedDocument) -> Option<Self> {
        let mut planned = Self::default();
        for (coordinate, flags) in document.coordinates().iter() {
            let owners = graph
                .field(coordinate)
                .map(FederatedField::owners)
                .filter(|owners| !owners.is_empty())?;
            planned.add(graph, (coordinate, flags), owners)?;
        }
        if document.introspection() {
            planned
                .introspection
                .extend(graph.subgraphs().iter().map(introspection_key));
        }
        (planned.keys().next().is_some() || !planned.iam_roots.is_empty()).then_some(planned)
    }

    /// The required keys, in order: each owner's key of each coordinate, then the introspection
    /// keys.
    fn keys(&self) -> impl Iterator<Item = &PermissionKey> {
        self.coordinates
            .iter()
            .flat_map(|coordinate| coordinate.owners.iter().map(|(key, _own)| key))
            .chain(&self.introspection)
    }

    /// The approximate bytes it holds.
    fn weight(&self) -> usize {
        let coordinates = self.coordinates.iter().map(PlannedCoordinate::weight);
        let introspection = self
            .introspection
            .iter()
            .map(|key| size_of::<PermissionKey>().saturating_add(key.to_string().len()));
        let roots = self
            .iam_roots
            .iter()
            .map(|root| size_of::<String>().saturating_add(root.len()));
        coordinates
            .chain(introspection)
            .chain(roots)
            .fold(size_of::<Self>(), usize::saturating_add)
    }

    /// Adds what the coordinate needs from its owners: the key of each owner but `iam` with the
    /// entries its marks come from, and for an owner `iam` the guard on a root field and nothing
    /// on a field below the root; `None` when the marks of the keys cannot be planned.
    fn add(
        &mut self,
        graph: &FederatedTypeGraph,
        (coordinate, flags): (&GraphQlCoordinate, PermissionFlags),
        owners: &[ServiceName],
    ) -> Option<()> {
        if ROOT_TYPES.contains(&coordinate.type_name().as_str())
            && owners.iter().any(ServiceName::is_iam)
        {
            self.iam_roots.push(coordinate.to_string());
        }
        let owners: Vec<_> = owners
            .iter()
            .filter(|owner| !owner.is_iam())
            .map(|owner| {
                let own = MarkSource::of(owner, coordinate);
                (coordinate.permission_key(owner), own)
            })
            .collect();
        if !owners.is_empty() {
            let shared = shared_sources(graph, coordinate)?;
            self.coordinates.push(PlannedCoordinate {
                flags,
                owners,
                shared,
            });
        }
        Some(())
    }

    /// The required keys with the marks of `snapshot`; `None` when a required entry is missing.
    fn resolve(&self, snapshot: &dyn PolicySnapshot) -> Option<Arc<[RequiredKey]>> {
        let mut marks = Marks::new(snapshot);
        let mut required = Vec::new();
        for coordinate in &self.coordinates {
            let shared = marks.of_all(&coordinate.shared)?;
            for (key, own) in &coordinate.owners {
                let flags = coordinate.flags.most_restrictive(shared);
                required.push(RequiredKey::new(
                    key.clone(),
                    flags.most_restrictive(marks.of(own)?),
                ));
            }
        }
        required.extend(
            self.introspection
                .iter()
                .map(|key| RequiredKey::new(key.clone(), PermissionFlags::NONE)),
        );
        Some(required.into())
    }
}

/// The catalogue entries whose marks every owner's key at `coordinate` carries besides its own:
/// those of `iam` for the same field when `iam` owns it too, and, when its type is an interface
/// or a union, those of every owner of the same field of every possible type, each `(owner, key)`
/// once; `None` when a possible type has no such field or only `iam` owns it there, as for a
/// selected field without an owner.
fn shared_sources(
    graph: &FederatedTypeGraph,
    coordinate: &GraphQlCoordinate,
) -> Option<Vec<MarkSource>> {
    let mut sources: Vec<MarkSource> = iam_sources(graph, coordinate).collect();
    for possible in graph.types().possible_types(coordinate.type_name()) {
        let behind = GraphQlCoordinate::new(possible.clone(), coordinate.field().clone());
        sources.extend(owner_sources(graph, &behind)?);
    }
    let mut seen = HashSet::with_capacity(sources.len());
    sources.retain(|source| seen.insert((source.owner.clone(), source.key.clone())));
    Some(sources)
}

/// The entries of every owner of the field at `coordinate`; `None` when the supergraph has no such
/// field or only `iam` owns it.
fn owner_sources(
    graph: &FederatedTypeGraph,
    coordinate: &GraphQlCoordinate,
) -> Option<Vec<MarkSource>> {
    let owners = graph.field(coordinate)?.owners();
    owners.iter().any(|owner| !owner.is_iam()).then(|| {
        owners
            .iter()
            .map(|owner| MarkSource::of(owner, coordinate))
            .collect()
    })
}

/// The entries of `iam` for the field at `coordinate` when `iam` owns it; a field of `iam` below
/// the root needs no key at the gateway, so they may be missing.
fn iam_sources(
    graph: &FederatedTypeGraph,
    coordinate: &GraphQlCoordinate,
) -> impl Iterator<Item = MarkSource> {
    graph
        .field(coordinate)
        .map_or(&[][..], FederatedField::owners)
        .iter()
        .filter(|owner| owner.is_iam())
        .map(|owner| MarkSource::of(owner, coordinate))
}

/// The marks that the catalogues of one snapshot give the keys of a plan, read once per owner.
///
/// A key carries every mark of every catalogue entry of its owner for it, typed or not and over
/// every active version, so no mark is ever dropped; a required entry that is missing has no marks
/// to read, and the request is refused rather than decided as if the key were unmarked.
struct Marks<'a> {
    snapshot: &'a dyn PolicySnapshot,
    read: HashMap<ServiceName, HashMap<&'a str, PermissionFlags>>,
}

impl<'a> Marks<'a> {
    fn new(snapshot: &'a dyn PolicySnapshot) -> Self {
        Self {
            snapshot,
            read: HashMap::new(),
        }
    }

    /// Every mark of `sources`; `None` when a required one has no entry.
    fn of_all(&mut self, sources: &[MarkSource]) -> Option<PermissionFlags> {
        sources
            .iter()
            .try_fold(PermissionFlags::NONE, |flags, source| {
                Some(flags.most_restrictive(self.of(source)?))
            })
    }

    /// The marks of `source`: none for an optional source without an entry, `None` for a
    /// required one.
    fn of(&mut self, source: &MarkSource) -> Option<PermissionFlags> {
        let snapshot = self.snapshot;
        let marks = self
            .read
            .entry(source.owner.clone())
            .or_insert_with(|| marks_by_key(snapshot.catalogue(&source.owner).unwrap_or_default()));
        marks
            .get(source.key.as_str())
            .copied()
            .or_else(|| (!source.required).then_some(PermissionFlags::NONE))
    }
}

/// The marks of `entries` by key: for each key, every mark that one of its entries carries.
fn marks_by_key(entries: &[CatalogueEntryState]) -> HashMap<&str, PermissionFlags> {
    let mut marks: HashMap<&str, PermissionFlags> = HashMap::new();
    for entry in entries {
        let merged = marks
            .entry(entry.key.as_str())
            .or_insert(PermissionFlags::NONE);
        *merged = merged.most_restrictive(entry_flags(entry));
    }
    marks
}

/// The key `gql:{service}:__introspection`, which carries no mark.
fn introspection_key(service: &ServiceName) -> PermissionKey {
    PermissionKey::Gql {
        service: service.clone(),
        coordinate: GqlCoordinate::Introspection,
    }
}
