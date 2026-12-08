//! The router bypass of a federated plan (Story 8.5 of issue #27, FR-26).
//!
//! An operation bypasses the router when one subgraph can answer it alone: every selected
//! coordinate, root and nested (`__typename` is never one), has exactly one owner and it is the same
//! for all of them, and the operation is neither introspection nor a subscription. A coordinate
//! counts only when no entity resolution can be involved: its field carries no federation hint
//! (`requires`, `provides`, `external`, `override`), the type that holds it, unless it is a root
//! type, is defined by that owner alone, and so is the type it returns, with every possible type of
//! an interface or a union. A type that another graph also defines, even as an unresolvable entity
//! stub, is one the router may fetch from that graph, so it keeps the operation on the router. The
//! IAM subgraph is never a bypass target. Any doubt keeps the router.
//!
//! The router validates every operation against the supergraph before it plans it, so an operation
//! bypasses it only when it would pass that validation too (QA-2 of issue #27): the analysis must
//! vouch for the rules that need no argument definition, and the arguments it records must be
//! defined on their fields, fit their types and include every required one ([`validation`]). An
//! operation the router would refuse, `{ projects(first: 1) { id } }` without a `first` argument
//! among them, goes to the router, which answers its validation error. The check runs once per
//! plan, so a cached or precomputed plan costs a request nothing more.
//!
//! The router also coerces the variable values of each request to their declared types (QA-3 of
//! issue #27). The plan keeps those types, and only an operation whose variables are all of
//! built-in scalar types bypasses the router; the target hands them to the request
//! ([`BypassVariables`]), whose values are checked against them before the bypass is taken.
//!
//! The owner depends on the supergraph alone, so the plan that the cache holds under the operation
//! and the supergraph hash keeps it. The binding of the owner to a gateway upstream does not: the
//! supergraph manifest carries the bindings, and a registration that changes only its binding
//! publishes a new manifest with the same supergraph hash, which keeps the cached plan. The upstream
//! and the path are therefore read from the snapshot of each request, never cached with the plan.

use iam_domain::{
    AnalyzedDocument, ChunkId, GqlName, GraphQlCoordinate, PolicySnapshot, ServiceName,
    SubgraphBinding, SubgraphName,
};

use super::super::super::graphql::ROOT_TYPES;
use crate::gateway::request_authorizer::BypassVariables;
use crate::gateway::snapshot_reads::FederatedTypeGraph;

mod validation;

/// The root type of subscriptions, which the router serves over its own transport.
const SUBSCRIPTION_ROOT: &str = "Subscription";

/// The subgraph that can answer every request of a plan alone, found against one supergraph.
#[derive(Debug)]
pub(super) struct BypassOwner {
    owner: ServiceName,
    graph: String,
    supergraph: ChunkId,
    variables: BypassVariables,
}

/// Where an operation that bypasses the router goes: the subgraph that answers it alone and the
/// gateway upstream and path that the snapshot of the request binds it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BypassTarget {
    /// The subgraph that owns every selected coordinate.
    pub owner: ServiceName,
    /// The upstream that serves the subgraph and the path it serves it at.
    pub binding: SubgraphBinding,
    /// The declared types of the variables of the operation, which the variable values of the
    /// request must coerce to before it bypasses the router.
    pub variables: BypassVariables,
}

impl BypassOwner {
    /// The owner that answers `document` alone over `graph`; `None` when the router is needed.
    pub(super) fn of(graph: &FederatedTypeGraph, document: &AnalyzedDocument) -> Option<Self> {
        let pending = document
            .pending_validation()
            .filter(|pending| validation::passes(graph, pending))?;
        if document.introspection() {
            return None;
        }
        let variables = BypassVariables::of(pending)?;
        let mut coordinates = document.coordinates().iter().map(|(at, _flags)| at);
        let owner = sole_owner(graph, coordinates.next()?)?;
        let alone = coordinates.all(|at| sole_owner(graph, at) == Some(owner));
        (alone && !owner.is_iam()).then(|| Self {
            owner: owner.clone(),
            graph: SubgraphName::new(owner.clone()).graph_value(),
            supergraph: graph.hash().clone(),
            variables,
        })
    }

    /// The subgraph that answers the operation alone.
    pub(super) const fn owner(&self) -> &ServiceName {
        &self.owner
    }

    /// The target on `snapshot`: the owner with the binding the snapshot gives its graph; `None`
    /// when the owner is unbound or the snapshot holds another supergraph than the one the owner
    /// was found against.
    pub(super) fn target(&self, snapshot: &dyn PolicySnapshot) -> Option<BypassTarget> {
        if snapshot.supergraph()?.hash != self.supergraph {
            return None;
        }
        let binding = snapshot.subgraph_binding(&self.graph)?;
        Some(BypassTarget {
            owner: self.owner.clone(),
            binding: binding.clone(),
            variables: self.variables.clone(),
        })
    }

    /// The approximate bytes it holds.
    pub(super) fn weight(&self) -> usize {
        size_of::<Self>()
            .saturating_add(self.owner.as_str().len())
            .saturating_add(self.graph.len())
            .saturating_add(self.supergraph.as_str().len())
            .saturating_add(self.variables.weight())
    }
}

/// The only owner of the field at `coordinate`, when it resolves the field without another graph:
/// the field is no subscription root field and carries no federation hint, and the type that holds
/// it, unless it is a root type, and the type it returns are that owner's alone.
fn sole_owner<'g>(
    graph: &'g FederatedTypeGraph,
    coordinate: &GraphQlCoordinate,
) -> Option<&'g ServiceName> {
    let parent = coordinate.type_name();
    if parent.as_str() == SUBSCRIPTION_ROOT {
        return None;
    }
    let field = graph
        .field(coordinate)
        .filter(|field| !field.has_federation_hints())?;
    let [owner] = field.owners() else {
        return None;
    };
    let held = ROOT_TYPES.contains(&parent.as_str()) || owned_alone(graph, parent, owner);
    let returned = &graph.types().field(coordinate)?.return_type;
    (held && returns_alone(graph, returned, owner)).then_some(owner)
}

/// Whether `returned` is a leaf type, or a type that `owner` alone defines with every possible
/// type of it.
fn returns_alone(graph: &FederatedTypeGraph, returned: &GqlName, owner: &ServiceName) -> bool {
    let types = graph.types();
    !types.is_composite(returned)
        || (owned_alone(graph, returned, owner)
            && types
                .possible_types(returned)
                .all(|possible| owned_alone(graph, possible, owner)))
}

/// Whether `owner` is the only graph that defines `type_name`.
fn owned_alone(graph: &FederatedTypeGraph, type_name: &GqlName, owner: &ServiceName) -> bool {
    matches!(graph.type_owners(type_name), [only] if only == owner)
}

#[cfg(test)]
mod tests;
