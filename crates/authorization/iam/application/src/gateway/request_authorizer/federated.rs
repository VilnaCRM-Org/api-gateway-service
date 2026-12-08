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
//!
//! A request of one operation that the decision lets through also carries the bypass target of
//! its plan, when it has one ([`FederatedAuthorization`], Story 8.6 of issue #27): the pipeline
//! reads it from the decision, so the plan is looked up once per request. A batch never carries
//! one, because the owner of its plan is found over the merged analysis of all its operations and
//! the router is the only target that answers a batch.

use std::sync::Arc;

use iam_domain::{DecisionReason, PolicySnapshot, ServiceName};

pub use self::plan::{BypassTarget, FederatedAuthorizationPlan, FederatedPlanCache};
pub use self::precompute::{Precomputed, operation_names};
use super::{
    Authorization, GraphQlAuthorization, RequestAuthorizer, RouteRequest, TracedAuthorization,
    subject_of,
};
use crate::access_decision_service::AccessDecisionService;
use crate::gateway::graphql_request::{
    Analysis, AnalysisSchema, Charge, GraphQlOperation, GraphQlRequestAnalyzer,
};
use crate::gateway::snapshot_reads::{FederatedTypeGraph, FederatedTypeGraphCache};
use crate::iam_access_guard::{GraphQlOperationRequest, IamAccessGuard};
use crate::principal::Principal;

mod plan;
mod precompute;

/// Decides the requests of federated routes from the supergraph of the loaded snapshot.
///
/// It shares the decision path, the GraphQL analyzer and the audit gate of the
/// [`RequestAuthorizer`] it wraps, and reads the type graph of a supergraph hash once through the
/// [`FederatedTypeGraphCache`]. A snapshot without a supergraph, or with one that makes no graph,
/// refuses every request as [`DecisionReason::UnknownService`]. With a [`FederatedPlanCache`], the
/// plan of an operation is computed once per supergraph hash.
///
/// A request whose plan is cached skips the parse budget of its subject: it is neither analysed
/// nor charged. That is intended, since the budget bounds the parsing a subject causes and a hit
/// parses nothing; the plan was charged to the subject that missed. The grants are still checked
/// on every request. A plan precomputed for a trusted document ([`Self::precompute`]) was charged
/// to no subject at all.
#[derive(Debug)]
pub struct FederatedRequestAuthorizer {
    authorizer: Arc<RequestAuthorizer>,
    graphs: Arc<FederatedTypeGraphCache>,
    plans: Option<Arc<dyn FederatedPlanCache>>,
}

/// The plan of the operations of a request, or the decision that stops the request before one:
/// `None` inside when the subject is over its parse budget.
type Planning = Result<Arc<FederatedAuthorizationPlan>, Option<TracedAuthorization>>;

/// What authorizing a federated request found: the decision, and where a request it lets through
/// may go instead of the router.
#[derive(Debug, PartialEq, Eq)]
pub struct FederatedAuthorization {
    /// The decision, as [`FederatedRequestAuthorizer::authorize`] returns it.
    pub authorization: GraphQlAuthorization,
    /// The subgraph that answers the request alone, with the upstream and the path the snapshot of
    /// the request binds it to; `None` for a batch, a request the decision stops, and whenever the
    /// router is needed (Story 8.6 of issue #27).
    pub bypass: Option<BypassTarget>,
}

/// The decision before the enforcement mode applies, with the plan it was made with when there is
/// one.
type Decided = (TracedAuthorization, Option<Arc<FederatedAuthorizationPlan>>);

impl FederatedRequestAuthorizer {
    /// An authorizer that decides through `authorizer` and reads supergraphs through `graphs`; it
    /// plans every request anew until [`Self::with_plans`] gives it a cache.
    #[must_use]
    pub const fn new(
        authorizer: Arc<RequestAuthorizer>,
        graphs: Arc<FederatedTypeGraphCache>,
    ) -> Self {
        Self {
            authorizer,
            graphs,
            plans: None,
        }
    }

    /// The same authorizer keeping the plans of the operations in `plans`.
    #[must_use]
    pub fn with_plans(mut self, plans: Arc<dyn FederatedPlanCache>) -> Self {
        self.plans = Some(plans);
        self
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
        self.authorize_routed(request, principal, operations)
            .await
            .authorization
    }

    /// Decides like [`Self::authorize`] and also names the bypass target of a request of one
    /// operation that the decision lets through, read from the plan the decision was made with
    /// against the snapshot of the request (Story 8.6 of issue #27).
    pub async fn authorize_routed(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        operations: &[GraphQlOperation],
    ) -> FederatedAuthorization {
        let Some((traced, plan)) = self.decided(request, principal, operations).await else {
            return FederatedAuthorization {
                authorization: GraphQlAuthorization::RateLimited,
                bypass: None,
            };
        };
        let traced = RequestAuthorizer::enforced(request.enforcement, traced);
        let passes = matches!(
            traced.authorization,
            Authorization::Allowed(_) | Authorization::WouldDeny(_)
        );
        let bypass = plan
            .filter(|_plan| passes && operations.len() == 1)
            .and_then(|plan| plan.bypass_target(request.snapshot.as_ref()));
        FederatedAuthorization {
            authorization: GraphQlAuthorization::Decided(traced),
            bypass,
        }
    }

    /// The decision before the enforcement mode of the route applies, with the plan it was made
    /// with; `None` when the subject is over its parse budget.
    async fn decided(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        operations: &[GraphQlOperation],
    ) -> Option<Decided> {
        let Some(analyzer) = self.authorizer.graphql.get() else {
            return Some((Authorization::Unavailable.into(), None));
        };
        let Some((schema, graph)) = self.schema(request).await else {
            return Some((
                Authorization::Denied(DecisionReason::UnknownService).into(),
                None,
            ));
        };
        let subject = principal.subject().to_string();
        match self
            .plan(analyzer, (&schema, &graph), &subject, operations)
            .await
        {
            Ok(plan) => Some((self.authorized(request, principal, &plan).await, Some(plan))),
            Err(stopped) => stopped.map(|traced| (traced, None)),
        }
    }

    /// The plan of `operations` over `graph`: the cached one, or the one of their analysis, which
    /// is then cached.
    async fn plan(
        &self,
        analyzer: &GraphQlRequestAnalyzer,
        (schema, graph): (&AnalysisSchema, &FederatedTypeGraph),
        subject: &str,
        operations: &[GraphQlOperation],
    ) -> Planning {
        let plans = self.plans.as_deref();
        if let Some(plan) = plans.and_then(|plans| plans.get(operations, graph.hash())) {
            return Ok(plan);
        }
        self.planned(
            analyzer,
            (schema, graph),
            Charge::Subject(subject),
            operations,
        )
        .await
    }

    /// The plan of the analysis of `operations` over `graph`, paid as `charge` tells, which is
    /// then cached; a refused plan is cached too, a refused analysis never is.
    async fn planned(
        &self,
        analyzer: &GraphQlRequestAnalyzer,
        (schema, graph): (&AnalysisSchema, &FederatedTypeGraph),
        charge: Charge<'_>,
        operations: &[GraphQlOperation],
    ) -> Planning {
        let document = match analyzer.analyze_charged(schema, charge, operations).await {
            Analysis::Analyzed(document) => document,
            Analysis::Refused(reason) => return Err(Some(Authorization::Denied(reason).into())),
            Analysis::Unavailable => return Err(Some(Authorization::Unavailable.into())),
            Analysis::RateLimited => return Err(None),
        };
        let plan = Arc::new(FederatedAuthorizationPlan::of(graph, &document));
        if let Some(plans) = self.plans.as_deref() {
            plans.insert(operations, graph.hash(), Arc::clone(&plan));
        }
        Ok(plan)
    }

    /// Reads the type graph of the supergraph of `snapshot` off the request path, so that the
    /// requests of this supergraph find it built; whether the snapshot has a graph.
    pub async fn prepare(&self, snapshot: &dyn PolicySnapshot) -> bool {
        self.graphs.read(snapshot).await.is_some()
    }

    /// Plans `operations` against the supergraph of `snapshot` and caches the plan, unless the
    /// cache holds it already; the parse is charged to no subject and bypasses the document
    /// cache.
    pub async fn precompute(
        &self,
        snapshot: &Arc<dyn PolicySnapshot>,
        operations: &[GraphQlOperation],
    ) -> Precomputed {
        let (Some(analyzer), Some(plans)) = (self.authorizer.graphql.get(), self.plans.as_deref())
        else {
            return Precomputed::Skipped;
        };
        let Some(graph) = self.graphs.read(snapshot.as_ref()).await else {
            return Precomputed::Skipped;
        };
        if plans.contains(operations, graph.hash()) {
            return Precomputed::Cached;
        }
        let schema = AnalysisSchema::Supergraph {
            service: ServiceName::federation().clone(),
            graph: Arc::clone(&graph),
        };
        let planned = self
            .planned(analyzer, (&schema, &graph), Charge::Background, operations)
            .await;
        planned.map_or(Precomputed::Refused, |_plan| Precomputed::Planned)
    }

    /// The schema the documents are analysed against, and the graph of the snapshot's supergraph;
    /// `None` when the snapshot holds no supergraph that makes a graph.
    async fn schema(
        &self,
        request: &RouteRequest<'_>,
    ) -> Option<(AnalysisSchema, Arc<FederatedTypeGraph>)> {
        let graph = self.graphs.read(request.snapshot.as_ref()).await?;
        let schema = AnalysisSchema::Supergraph {
            service: request.service.clone(),
            graph: Arc::clone(&graph),
        };
        Some((schema, graph))
    }

    /// The decision of `plan`: the IAM root fields through the guard, and every key the owners of
    /// the coordinates require with the marks of the request's snapshot. A guard denial is the
    /// answer, but the keys are still decided so that the access-decision log names those missing.
    async fn authorized(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        plan: &FederatedAuthorizationPlan,
    ) -> TracedAuthorization {
        let Some(required) = plan.required(request.snapshot) else {
            return Authorization::Denied(DecisionReason::UnknownOperation).into();
        };
        let decisions = self.authorizer.decisions(request.snapshot);
        let version = request.snapshot.version();
        let guarded = self
            .guarded(request, principal, &decisions, plan.iam_root_fields())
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

#[cfg(test)]
mod tests;
