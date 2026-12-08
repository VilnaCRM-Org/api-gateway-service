//! The authorization of a REST request that the gateway matched to a route (FR-4, FR-13, FR-59).

use std::sync::{Arc, OnceLock};

use iam_domain::{
    AccessCheck, AccessTarget, DecisionOutcome, DecisionReason, EnforcementMode, HttpMethod,
    NormalizedPath, PolicySnapshot, PolicyVersion, RestTarget, ServiceName, SubjectId, SubjectRef,
    TokenRepository,
};
use shared_domain::{Clock, CommandBus, UuidGenerator};

use super::graphql_request::{GraphQlOperation, GraphQlRequestAnalyzer};
use super::snapshot_reads::{CatalogueCache, LoadedSnapshotReads};
use crate::access_decision_service::AccessDecisionService;
use crate::access_log::{AuditGate, AuditSlot, DecisionTrace};
use crate::error::IamError;
use crate::iam_access_guard::{IamAccessGuard, OperationRequest};
use crate::operation_rules::OperationRules;
use crate::principal::Principal;
use crate::service_catalog_loader::ServiceCatalogLoader;

/// The request to authorize, with the one snapshot every read of it uses.
#[derive(Debug, Clone, Copy)]
pub struct RouteRequest<'request> {
    /// The snapshot the request loaded; the decision reads nothing else.
    pub snapshot: &'request Arc<dyn PolicySnapshot>,
    /// The service of the matched route, whose catalogue the operation is looked up in.
    pub service: &'request ServiceName,
    /// What the gateway does with a denial on the matched route (FR-69).
    pub enforcement: EnforcementMode,
    /// The HTTP method.
    pub method: HttpMethod,
    /// The normalised path.
    pub path: &'request NormalizedPath,
    /// The request id, recorded with a refusal of one of IAM's own operations.
    pub request_id: Option<&'request str>,
}

/// What authorizing a request found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authorization {
    /// The principal holds what the operation requires; the version is the one of the snapshot.
    Allowed(PolicyVersion),
    /// The principal may not do it; the reason code never names an operation of another service.
    Denied(DecisionReason),
    /// The request is denied, but its route is in audit mode: it is forwarded, and the decision
    /// outcome carries [`DecisionReason::AuditModeWouldDeny`]. The reason is the one that
    /// enforce mode would have refused with.
    WouldDeny(DecisionReason),
    /// The decision could not be made on the policy that was read: the request fails closed.
    Unavailable,
    /// The request is on an always-audit or sensitive key and the audit lane cannot take its
    /// record: audit-or-deny refuses it (Story 14.2).
    AuditUnavailable,
}

/// What authorizing a request found, with the facts of the decision that the access log records.
#[derive(Debug, PartialEq, Eq)]
pub struct TracedAuthorization {
    /// The answer.
    pub authorization: Authorization,
    /// What the decision knows about the key it was made on; empty for a request of IAM's own
    /// routes, which the rule table decides without a catalogue key.
    pub trace: DecisionTrace,
    /// The keys that were denied.
    pub denied: Vec<String>,
    /// The audit slot that an allow on an always-audit or sensitive key reserved; the request
    /// holds it until its record reaches the writer, and gives it back by dropping it.
    pub audit_slot: Option<AuditSlot>,
}

impl From<Authorization> for TracedAuthorization {
    fn from(authorization: Authorization) -> Self {
        Self {
            authorization,
            trace: DecisionTrace::default(),
            denied: Vec::new(),
            audit_slot: None,
        }
    }
}

/// Decides the REST requests of the gateway from one loaded snapshot.
///
/// The operation is looked up in the catalogue of the service of the route only, so the answer for
/// an operation that the service does not have is the same whether or not another service has it.
/// A request for one of IAM's own routes (service `iam`) is decided by the rule table of
/// [`IamAccessGuard`], which `iam-control` applies again to what the gateway lets through; every
/// other request is decided by the [`AccessDecisionService`] on the key of the matched operation.
/// Both read the snapshot through [`LoadedSnapshotReads`].
///
/// A request that the decision allows on an always-audit or sensitive key is refused with
/// [`Authorization::AuditUnavailable`] while the [`AuditGate`] of [`Self::with_audit_gate`] is
/// closed: the audit lane is full, or its oldest record has waited for the log store longer than
/// `ACCESS_LOG_AUDIT_MAX_PENDING`.
///
/// A row of the decision API whose rule depends on the services that the body names is decided
/// without the body, so a caller needs `iam:validate:*` for it through the gateway.
#[derive(Debug)]
pub struct RequestAuthorizer {
    tokens: Arc<dyn TokenRepository>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn UuidGenerator>,
    commands: Arc<dyn CommandBus>,
    cache: Arc<CatalogueCache>,
    audit_gate: OnceLock<Arc<AuditGate>>,
    graphql: OnceLock<Arc<GraphQlRequestAnalyzer>>,
}

impl RequestAuthorizer {
    /// An authorizer over the ports of the decision path; `commands` takes the refusals of IAM's
    /// own operations.
    #[must_use]
    pub fn new(
        tokens: Arc<dyn TokenRepository>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn UuidGenerator>,
        commands: Arc<dyn CommandBus>,
    ) -> Self {
        Self {
            tokens,
            clock,
            ids,
            commands,
            cache: Arc::new(CatalogueCache::new()),
            audit_gate: OnceLock::new(),
            graphql: OnceLock::new(),
        }
    }

    /// The same authorizer under audit-or-deny: while `gate` is closed it refuses what it would
    /// allow on an always-audit or sensitive key.
    #[must_use]
    pub fn with_audit_gate(self, gate: Arc<AuditGate>) -> Self {
        self.install_audit_gate(gate);
        self
    }

    /// Puts the authorizer, which the pipeline already shares, under audit-or-deny. The first gate
    /// installed stays; a second one is ignored.
    pub fn install_audit_gate(&self, gate: Arc<AuditGate>) {
        drop(self.audit_gate.set(gate));
    }

    /// Puts the authorizer, which the pipeline already shares, in charge of the GraphQL routes
    /// with `analyzer`. The first analyzer installed stays; a second one is ignored.
    pub fn install_graphql(&self, analyzer: Arc<GraphQlRequestAnalyzer>) {
        drop(self.graphql.set(analyzer));
    }

    /// The same authorizer deciding GraphQL requests with `analyzer`.
    #[must_use]
    pub fn with_graphql(self, analyzer: Arc<GraphQlRequestAnalyzer>) -> Self {
        self.install_graphql(analyzer);
        self
    }

    /// Decides whether `principal` may send the `operations` of one GraphQL request: it needs the
    /// key of every coordinate that any of them selects, and `gql:{service}:__introspection` for
    /// an introspection query. Without an analyzer the request fails closed.
    pub async fn authorize_graphql(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        operations: &[GraphQlOperation],
    ) -> GraphQlAuthorization {
        graphql::decided(self, request, principal, operations)
            .await
            .map_or(GraphQlAuthorization::RateLimited, |traced| {
                GraphQlAuthorization::Decided(Self::enforced(request.enforcement, traced))
            })
    }

    /// Decides like [`Self::authorize_graphql`] and also names the permission keys the documents
    /// required, so that a caller can record what an allowed operation rests on (Story 11.3).
    /// `None` when the subject is over its parse budget.
    pub async fn authorize_graphql_keyed(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        operations: &[GraphQlOperation],
    ) -> Option<(TracedAuthorization, Vec<String>)> {
        graphql::decided_keyed(self, request, principal, operations)
            .await
            .map(|(traced, keys)| (Self::enforced(request.enforcement, traced), keys))
    }

    /// Audit-or-deny: an allow on a key whose record must be audited becomes
    /// [`Authorization::AuditUnavailable`] while the audit lane cannot take the record.
    fn audited(&self, traced: TracedAuthorization) -> TracedAuthorization {
        let recorded = traced.trace.flags.is_audit_always() || traced.trace.flags.is_sensitive();
        if !recorded || !matches!(traced.authorization, Authorization::Allowed(_)) {
            return traced;
        }
        let Some(gate) = self.audit_gate.get() else {
            return traced;
        };
        match gate.reserve() {
            Some(slot) => TracedAuthorization {
                audit_slot: Some(slot),
                ..traced
            },
            None => TracedAuthorization {
                authorization: Authorization::AuditUnavailable,
                ..traced
            },
        }
    }

    /// Decides whether `principal` may send `request`.
    pub async fn authorize(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
    ) -> Authorization {
        self.authorize_traced(request, principal)
            .await
            .authorization
    }

    /// Decides like [`Self::authorize`] and also returns what the decision knows about the key it
    /// was made on, for the access log.
    pub async fn authorize_traced(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
    ) -> TracedAuthorization {
        let traced = self.decided(request, principal).await;
        Self::enforced(request.enforcement, traced)
    }

    /// The decision of the request, before the enforcement mode of its route applies.
    async fn decided(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
    ) -> TracedAuthorization {
        let decisions = self.decisions(request.snapshot);
        let version = request.snapshot.version();
        if request.service.is_iam() {
            Self::authorize_iam(decisions, request, principal, &self.commands, version)
                .await
                .into()
        } else {
            let check = check(request);
            let (outcome, trace) = decisions
                .decide_traced_for_subject(subject_of(principal), &check)
                .await;
            self.audited(TracedAuthorization {
                authorization: Self::authorization_of(&outcome, version),
                trace,
                denied: outcome.denied().to_vec(),
                audit_slot: None,
            })
        }
    }

    /// The enforcement mode of the route: in audit mode a denial becomes
    /// [`Authorization::WouldDeny`], so the request goes on. Authentication has run before the
    /// decision, so a request without a valid token never gets here, and a decision that could
    /// not be made stays refused.
    fn enforced(mode: EnforcementMode, traced: TracedAuthorization) -> TracedAuthorization {
        match (mode, traced.authorization) {
            (EnforcementMode::Audit, Authorization::Denied(reason)) => TracedAuthorization {
                authorization: Authorization::WouldDeny(reason),
                ..traced
            },
            _ => traced,
        }
    }

    /// The decision for a route flagged `anonymous` (FR-63): an allow at the version of the
    /// snapshot, without a key to hold and without a catalogue read. The pipeline calls it instead
    /// of authenticating the request, so no token is resolved and no principal exists; the
    /// freshness check, the body limit and the rate limits stay with the pipeline.
    #[must_use]
    pub fn authorize_anonymous(request: &RouteRequest<'_>) -> TracedAuthorization {
        Authorization::Allowed(request.snapshot.version()).into()
    }

    /// The decision path over `snapshot`, built for one request: its parts are shared handles.
    fn decisions(&self, snapshot: &Arc<dyn PolicySnapshot>) -> Arc<AccessDecisionService> {
        let reads = Arc::new(LoadedSnapshotReads::new(
            Arc::clone(snapshot),
            Arc::clone(&self.cache),
        ));
        Arc::new(AccessDecisionService::new(
            Arc::clone(&self.tokens),
            ServiceCatalogLoader::new(Arc::<LoadedSnapshotReads>::clone(&reads)),
            reads,
            Arc::clone(&self.clock),
            Arc::clone(&self.ids),
        ))
    }

    async fn authorize_iam(
        decisions: Arc<AccessDecisionService>,
        request: &RouteRequest<'_>,
        principal: &Principal,
        commands: &Arc<dyn CommandBus>,
        version: PolicyVersion,
    ) -> Authorization {
        let Some(rule) = OperationRules::resolve(request.method, request.path) else {
            return Authorization::Denied(DecisionReason::PermissionMissing);
        };
        let path = request.path.canonical();
        let operation = OperationRequest {
            method: rule.method.as_str(),
            template: rule.template,
            path: path.as_str(),
            services: &[],
            request_id: request.request_id,
        };
        let guard = IamAccessGuard::new(decisions, Arc::clone(commands));
        Self::guarded(guard.authorize(principal, &operation).await, version)
    }

    /// What the answer of the guard means for the request: a refusal is a denial, and anything
    /// else that is not an allow is a policy that could not be read.
    fn guarded(answer: Result<(), IamError>, version: PolicyVersion) -> Authorization {
        match answer {
            Ok(()) => Authorization::Allowed(version),
            Err(IamError::Forbidden | IamError::PermissionDenied) => {
                Authorization::Denied(DecisionReason::PermissionMissing)
            }
            Err(_unavailable) => Authorization::Unavailable,
        }
    }

    fn authorization_of(outcome: &DecisionOutcome, version: PolicyVersion) -> Authorization {
        if outcome.decision().is_allow() {
            Authorization::Allowed(version)
        } else if outcome.reason() == DecisionReason::Unavailable {
            Authorization::Unavailable
        } else {
            Authorization::Denied(outcome.reason())
        }
    }
}

/// The check of the operation: a REST target on the service of the route, with the path in the
/// form the upstream receives, so that what is decided is what is forwarded.
fn check(request: &RouteRequest<'_>) -> AccessCheck {
    let path = request.path.canonical().as_str().to_owned();
    AccessCheck::new(
        request.service.clone(),
        AccessTarget::Rest(RestTarget::new(request.method, path)),
        None,
        None,
    )
}

/// The subject that the token of the principal proved.
fn subject_of(principal: &Principal) -> SubjectRef {
    match principal.subject() {
        SubjectId::User(id) => SubjectRef::user(*id),
        SubjectId::Service(name) => SubjectRef::service(name.clone()),
    }
}

mod bypass_variables;
mod federated;
mod graphql;

pub use bypass_variables::{BypassVariables, VariableValue, VariableValues};
pub use federated::{
    BypassTarget, FederatedAuthorization, FederatedAuthorizationPlan, FederatedPlanCache,
    FederatedRequestAuthorizer, Precomputed, operation_names,
};
pub use graphql::GraphQlAuthorization;

#[cfg(test)]
mod tests;
