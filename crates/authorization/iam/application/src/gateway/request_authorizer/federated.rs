//! The authorization of a federated GraphQL request against the snapshot supergraph (ADR 0034,
//! Story 5.3 of issue #27, FR-14).
//!
//! The documents are analysed against the [`FederatedTypeGraph`] of the supergraph the gateway
//! applied, by the same analyzer, document cache, parse budget and document limits as a GraphQL
//! route. Every selected coordinate then needs `gql:{owner}:{Type}.{field}` of every subgraph that
//! owns it, so the router's choice of subgraph can never widen access. Root fields owned by `iam`
//! are decided by the rule table of [`IamAccessGuard`], as on IAM's own GraphQL route; non-root
//! fields owned by `iam` are reached through an entity reference and decided by IAM's entity
//! resolver, so they need no key at the gateway. An introspection query needs
//! `gql:{service}:__introspection` of every subgraph. A key carries every sensitive and
//! always-audit mark of every entry of the owner's catalogue for it, typed or not, and a field
//! selected through an interface or a union also carries the marks of the same field of every
//! possible type, so a wildcard never covers a sensitive field and the audit gate applies as on the
//! owner's own route; a key without a catalogue entry refuses the request as an unknown operation.
//! The decision is all or nothing, and the keys that are missing go to the access-decision log,
//! never to the answer, also when the guard denies an IAM root field.

use std::collections::HashMap;
use std::sync::Arc;

use iam_domain::{
    AnalyzedDocument, CatalogueEntryState, DecisionReason, GqlCoordinate, GraphQlCoordinate,
    PermissionFlags, PermissionKey, PolicySnapshot, RequiredKey, ServiceName,
};

use super::graphql::ROOT_TYPES;
use super::{
    Authorization, GraphQlAuthorization, RequestAuthorizer, RouteRequest, TracedAuthorization,
    subject_of,
};
use crate::access_decision_service::AccessDecisionService;
use crate::gateway::graphql_request::{Analysis, AnalysisSchema, GraphQlOperation};
use crate::gateway::snapshot_reads::{
    FederatedField, FederatedTypeGraph, FederatedTypeGraphCache, entry_flags,
};
use crate::iam_access_guard::{GraphQlOperationRequest, IamAccessGuard};
use crate::principal::Principal;

/// Decides the requests of federated routes from the supergraph of the loaded snapshot.
///
/// It shares the decision path, the GraphQL analyzer and the audit gate of the
/// [`RequestAuthorizer`] it wraps, and reads the type graph of a supergraph hash once through the
/// [`FederatedTypeGraphCache`]. A snapshot without a supergraph, or with one that makes no graph,
/// refuses every request as [`DecisionReason::UnknownService`].
#[derive(Debug)]
pub struct FederatedRequestAuthorizer {
    authorizer: Arc<RequestAuthorizer>,
    graphs: Arc<FederatedTypeGraphCache>,
}

impl FederatedRequestAuthorizer {
    /// An authorizer that decides through `authorizer` and reads supergraphs through `graphs`.
    #[must_use]
    pub const fn new(
        authorizer: Arc<RequestAuthorizer>,
        graphs: Arc<FederatedTypeGraphCache>,
    ) -> Self {
        Self { authorizer, graphs }
    }

    /// Decides whether `principal` may send the `operations` of one request to the federated
    /// route of `request`. Without an analyzer the request fails closed; a subject over its parse
    /// budget is [`GraphQlAuthorization::RateLimited`].
    pub async fn authorize(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        operations: &[GraphQlOperation],
    ) -> GraphQlAuthorization {
        self.decided(request, principal, operations).await.map_or(
            GraphQlAuthorization::RateLimited,
            |traced| {
                GraphQlAuthorization::Decided(RequestAuthorizer::enforced(
                    request.enforcement,
                    traced,
                ))
            },
        )
    }

    /// The decision before the enforcement mode of the route applies; `None` when the subject is
    /// over its parse budget.
    async fn decided(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        operations: &[GraphQlOperation],
    ) -> Option<TracedAuthorization> {
        let Some(analyzer) = self.authorizer.graphql.get() else {
            return Some(Authorization::Unavailable.into());
        };
        let Some((schema, graph)) = self.schema(request) else {
            return Some(Authorization::Denied(DecisionReason::UnknownService).into());
        };
        let subject = principal.subject().to_string();
        match analyzer.analyze_in(&schema, &subject, operations).await {
            Analysis::Analyzed(document) => {
                Some(self.authorized(request, principal, &graph, &document).await)
            }
            Analysis::Refused(reason) => Some(Authorization::Denied(reason).into()),
            Analysis::Unavailable => Some(Authorization::Unavailable.into()),
            Analysis::RateLimited => None,
        }
    }

    /// The schema the documents are analysed against, and the graph of the snapshot's supergraph;
    /// `None` when the snapshot holds no supergraph that makes a graph.
    fn schema(
        &self,
        request: &RouteRequest<'_>,
    ) -> Option<(AnalysisSchema, Arc<FederatedTypeGraph>)> {
        let graph = self.graphs.read(request.snapshot.as_ref())?;
        let schema = AnalysisSchema::Supergraph {
            service: request.service.clone(),
            graph: Arc::clone(&graph),
        };
        Some((schema, graph))
    }

    /// The decision over the coordinates of the analysed documents: the IAM root fields through
    /// the guard, and every key the owners of the coordinates require. A guard denial is the
    /// answer, but the keys are still decided so that the access-decision log names those missing.
    async fn authorized(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        graph: &FederatedTypeGraph,
        document: &AnalyzedDocument,
    ) -> TracedAuthorization {
        let unknown = || Authorization::Denied(DecisionReason::UnknownOperation).into();
        let Some(plan) = Plan::of(graph, document) else {
            return unknown();
        };
        let Some(required) = plan.required(request.snapshot.as_ref(), graph) else {
            return unknown();
        };
        let decisions = self.authorizer.decisions(request.snapshot);
        let version = request.snapshot.version();
        let guarded = self
            .guarded(request, principal, &decisions, &plan.iam_roots)
            .await;
        if !plan.needs_keys()
            && let Some(answer) = guarded
        {
            return answer.into();
        }
        let (outcome, trace) = decisions
            .decide_required_traced(subject_of(principal), &required)
            .await;
        let authorization = guarded
            .filter(|answer| *answer != Authorization::Allowed(version))
            .unwrap_or_else(|| RequestAuthorizer::authorization_of(&outcome, version));
        self.authorizer.audited(TracedAuthorization {
            authorization,
            trace,
            denied: outcome.denied().to_vec(),
            audit_slot: None,
        })
    }

    /// The answer of the IAM access guard on the IAM root fields `roots`; `None` when there are
    /// none.
    async fn guarded(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        decisions: &Arc<AccessDecisionService>,
        roots: &[String],
    ) -> Option<Authorization> {
        if roots.is_empty() {
            return None;
        }
        let guard =
            IamAccessGuard::new(Arc::clone(decisions), Arc::clone(&self.authorizer.commands));
        let selected = GraphQlOperationRequest {
            coordinates: roots,
            services: &[],
            request_id: request.request_id,
        };
        let answer = guard.authorize_graphql(principal, &selected).await;
        Some(RequestAuthorizer::guarded(
            answer,
            request.snapshot.version(),
        ))
    }
}

/// What the documents of one request need: the owners and coordinates whose keys are required,
/// with the flags the documents found, the services whose introspection key is required, and the
/// `{Type}.{field}` texts of the root fields that `iam` owns.
#[derive(Debug, Default)]
struct Plan {
    owned: Vec<(ServiceName, GraphQlCoordinate, PermissionFlags)>,
    introspection: Vec<ServiceName>,
    iam_roots: Vec<String>,
}

impl Plan {
    /// The plan of `document` over `graph`; `None` when a coordinate has no owner, or when the
    /// document needs nothing at all, so that such a request is refused rather than allowed.
    fn of(graph: &FederatedTypeGraph, document: &AnalyzedDocument) -> Option<Self> {
        let mut plan = Self::default();
        for (coordinate, flags) in document.coordinates().iter() {
            let owners = graph
                .field(coordinate)
                .map(FederatedField::owners)
                .filter(|owners| !owners.is_empty())?;
            plan.add(coordinate, flags, owners);
        }
        if document.introspection() {
            plan.introspection.extend_from_slice(graph.subgraphs());
        }
        (plan.needs_keys() || !plan.iam_roots.is_empty()).then_some(plan)
    }

    /// Whether the plan needs a key besides the IAM root fields.
    const fn needs_keys(&self) -> bool {
        !self.owned.is_empty() || !self.introspection.is_empty()
    }

    /// The required keys, each with the flags of the document made at least as restrictive as
    /// the marks of [`Marks::required`]; `None` when a key has no entry in its owner's catalogue.
    fn required(
        &self,
        snapshot: &dyn PolicySnapshot,
        graph: &FederatedTypeGraph,
    ) -> Option<Vec<RequiredKey>> {
        let mut marks = Marks::new(snapshot);
        let mut required = Vec::with_capacity(self.owned.len());
        for (owner, coordinate, flags) in &self.owned {
            let marked = marks.required(graph, owner, coordinate)?;
            let key = coordinate.permission_key(owner);
            required.push(RequiredKey::new(key, flags.most_restrictive(marked)));
        }
        required.extend(self.introspection.iter().map(introspection_key));
        Some(required)
    }

    /// Adds what the coordinate needs from each of its owners: the owner's key, or for an owner
    /// `iam` the guard on a root field and nothing on a field below the root.
    fn add(
        &mut self,
        coordinate: &GraphQlCoordinate,
        flags: PermissionFlags,
        owners: &[ServiceName],
    ) {
        let root = ROOT_TYPES.contains(&coordinate.type_name().as_str());
        for owner in owners {
            if !owner.is_iam() {
                self.owned.push((owner.clone(), coordinate.clone(), flags));
            } else if root {
                self.iam_roots.push(coordinate.to_string());
            }
        }
    }
}

/// The marks that the catalogues of the owners give the keys of one request, read once per owner.
///
/// A key carries every mark of every catalogue entry of its owner for it, typed or not and over
/// every active version, and of the entries of `iam` for the same field when `iam` owns it too, so
/// no mark is ever dropped; a key without an entry has no marks to read, and the request is
/// refused rather than decided as if the key were unmarked.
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

    /// The marks of the key of `owner` at `coordinate`; `None` when the owner's catalogue has no
    /// entry for it.
    fn of(
        &mut self,
        owner: &ServiceName,
        coordinate: &GraphQlCoordinate,
    ) -> Option<PermissionFlags> {
        let key = coordinate.permission_key(owner).to_string();
        let snapshot = self.snapshot;
        let marks = self
            .read
            .entry(owner.clone())
            .or_insert_with(|| marks_by_key(snapshot.catalogue(owner).unwrap_or_default()));
        marks.get(key.as_str()).copied()
    }

    /// The marks of the key of `owner` at `coordinate` with those of [`Self::of_iam`] and, when
    /// its type is an interface or a union, of the same field of every possible type; `None` when
    /// one of those keys has no catalogue entry or a possible type has no such field.
    fn required(
        &mut self,
        graph: &FederatedTypeGraph,
        owner: &ServiceName,
        coordinate: &GraphQlCoordinate,
    ) -> Option<PermissionFlags> {
        let own = self.of(owner, coordinate)?;
        let mut flags = own.most_restrictive(self.of_iam(graph, coordinate));
        for possible in graph.types().possible_types(coordinate.type_name()) {
            let behind = GraphQlCoordinate::new(possible.clone(), coordinate.field().clone());
            flags = flags.most_restrictive(self.of_owners(graph, &behind)?);
        }
        Some(flags)
    }

    /// The marks of the keys of every owner of the field at `coordinate` but `iam`, with those of
    /// [`Self::of_iam`]; `None` when the supergraph has no such field, when only `iam` owns it, or
    /// when one of those keys has no catalogue entry, as for a selected field without an owner.
    fn of_owners(
        &mut self,
        graph: &FederatedTypeGraph,
        coordinate: &GraphQlCoordinate,
    ) -> Option<PermissionFlags> {
        let owners = graph.field(coordinate)?.owners();
        let mut services = owners.iter().filter(|owner| !owner.is_iam()).peekable();
        services.peek()?;
        let flags = services.try_fold(PermissionFlags::NONE, |flags, owner| {
            Some(flags.most_restrictive(self.of(owner, coordinate)?))
        })?;
        Some(flags.most_restrictive(self.of_iam(graph, coordinate)))
    }

    /// The marks of the entries of `iam` for the field at `coordinate` when `iam` owns it; none
    /// without an entry, since a field of `iam` below the root needs no key at the gateway.
    fn of_iam(
        &mut self,
        graph: &FederatedTypeGraph,
        coordinate: &GraphQlCoordinate,
    ) -> PermissionFlags {
        let owners = graph
            .field(coordinate)
            .map_or(&[][..], FederatedField::owners);
        owners
            .iter()
            .filter(|owner| owner.is_iam())
            .filter_map(|owner| self.of(owner, coordinate))
            .fold(PermissionFlags::NONE, PermissionFlags::most_restrictive)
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

/// The key `gql:{service}:__introspection`.
fn introspection_key(service: &ServiceName) -> RequiredKey {
    let key = PermissionKey::Gql {
        service: service.clone(),
        coordinate: GqlCoordinate::Introspection,
    };
    RequiredKey::new(key, PermissionFlags::NONE)
}

#[cfg(test)]
mod tests;
