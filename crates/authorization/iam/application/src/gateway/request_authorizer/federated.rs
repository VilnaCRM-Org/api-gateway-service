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
//! `gql:{service}:__introspection` of every subgraph. A key carries the sensitive and always-audit
//! marks of the owner's catalogue, so a wildcard never covers a sensitive field and the audit gate
//! applies as on the owner's own route. The decision is all or nothing, and the keys
//! that are missing go to the access-decision log, never to the answer.

use std::sync::Arc;

use iam_domain::{
    AnalyzedDocument, DecisionReason, GqlCoordinate, GraphQlCoordinate, PermissionFlags,
    PermissionKey, PolicyReadRepository as _, RequiredKey, ServiceCatalog, ServiceName,
};

use super::graphql::ROOT_TYPES;
use super::{
    Authorization, GraphQlAuthorization, RequestAuthorizer, RouteRequest, TracedAuthorization,
    subject_of,
};
use crate::gateway::graphql_request::{Analysis, AnalysisSchema, GraphQlOperation};
use crate::gateway::snapshot_reads::{
    FederatedField, FederatedTypeGraph, FederatedTypeGraphCache, LoadedSnapshotReads,
    snapshot_epoch,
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
        let epoch = snapshot_epoch(request.snapshot.as_ref())?;
        let schema = AnalysisSchema::Supergraph {
            service: request.service.clone(),
            epoch,
            graph: Arc::clone(&graph),
        };
        Some((schema, graph))
    }

    /// The decision over the coordinates of the analysed documents: the IAM root fields through
    /// the guard first, then every key the owners of the coordinates require.
    async fn authorized(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        graph: &FederatedTypeGraph,
        document: &AnalyzedDocument,
    ) -> TracedAuthorization {
        let Some(plan) = Plan::of(graph, document) else {
            return Authorization::Denied(DecisionReason::UnknownOperation).into();
        };
        let decisions = self.authorizer.decisions(request.snapshot);
        let version = request.snapshot.version();
        if !plan.iam_roots.is_empty() {
            let guard = IamAccessGuard::new(
                Arc::clone(&decisions),
                Arc::clone(&self.authorizer.commands),
            );
            let selected = GraphQlOperationRequest {
                coordinates: &plan.iam_roots,
                services: &[],
                request_id: request.request_id,
            };
            let answer = guard.authorize_graphql(principal, &selected).await;
            let answer = RequestAuthorizer::guarded(answer, version);
            if !plan.needs_keys() || answer != Authorization::Allowed(version) {
                return answer.into();
            }
        }
        let reads = LoadedSnapshotReads::new(
            Arc::clone(request.snapshot),
            Arc::clone(&self.authorizer.cache),
        );
        let required = plan.required(&reads).await;
        let (outcome, trace) = decisions
            .decide_required_traced(subject_of(principal), &required)
            .await;
        self.authorizer.audited(TracedAuthorization {
            authorization: RequestAuthorizer::authorization_of(&outcome, version),
            trace,
            denied: outcome.denied().to_vec(),
            audit_slot: None,
        })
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
    /// those of its owner's catalogue.
    async fn required(&self, reads: &LoadedSnapshotReads) -> Vec<RequiredKey> {
        let mut required = Vec::new();
        for (owner, coordinate, flags) in &self.owned {
            let catalogue = catalogue_flags(reads, owner, coordinate).await;
            let key = coordinate.permission_key(owner);
            required.push(RequiredKey::new(key, flags.most_restrictive(catalogue)));
        }
        required.extend(self.introspection.iter().map(introspection_key));
        required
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

/// The flags that the catalogue of `owner` gives the field at `coordinate`: the most restrictive over
/// its active versions; none when the owner has no catalogue or no typed entry for the field.
async fn catalogue_flags(
    reads: &LoadedSnapshotReads,
    owner: &ServiceName,
    coordinate: &GraphQlCoordinate,
) -> PermissionFlags {
    let catalog = reads.read_service_catalog(owner).await.ok().flatten();
    catalog
        .iter()
        .flat_map(ServiceCatalog::type_graphs)
        .filter_map(|graph| graph.field(coordinate))
        .fold(PermissionFlags::NONE, |merged, field| {
            merged.most_restrictive(field.flags)
        })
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
