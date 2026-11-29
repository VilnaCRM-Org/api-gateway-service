//! The unit of work that runs the administrative-rights guards of a change before it commits
//! (FR-24, FR-25, FR-30, FR-34).
//!
//! A change names the check it needs ([`GuardCheck`]); this unit of work reads the actor's policy
//! from the policy store (PostgreSQL, never the snapshot) and decides with `EscalationGuard` or
//! `SpecScopeGuard`, or `RouteScopeGuard` for a change of the gateway configuration. A refusal offers
//! a rejected attempt to the bounded buffer, so the answer never waits for the chain-head lock of
//! the audit log (FR-49), and answers [`RepositoryError::Forbidden`]. A change of an administrator
//! assignment asks the safeguard of the last administrator after its rights check. A change that passes commits through the unit of work it wraps
//! with the policy version the decision read added as a guard: the transaction locks the policy
//! version, so a change that a concurrent write made stale is refused as a conflict instead of
//! committing on a decision that no longer holds.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ActorRef, AnonymousRouteGuard, AnonymousRouteRefused, AuditAction, AuditReason, AuditTarget,
    ChangeReceipt, EscalationDenied, EscalationGuard, ForwardCredentialsGuard,
    ForwardCredentialsRefused, GrantedKey, GraphQlPermissionRepository, GuardCheck, IamChange,
    IamUnitOfWork, InvalidIamValue, PermissionGrant, PermissionKey, PermissionKeyKind,
    PolicyReadRepository, PolicyVersion, RejectedAttempt, RejectedAttemptLog, RepositoryError,
    RestPermissionRepository, RoleId, RoleRepository, RouteScopeGuard, ServiceName,
    SpecScopeDenied, SpecScopeGuard, SubjectPolicy, SubjectRef, WriteMode,
};
use shared_domain::Clock;

use crate::administrator_safeguard::{AdministratorSafeguard, Admission};
use crate::error::IamError;

/// The stores that a check reads besides the policy of the actor.
#[derive(Debug, Clone)]
pub struct GuardReads {
    /// The policy of the actor.
    pub policy: Arc<dyn PolicyReadRepository>,
    /// The roles, for the grants of an assigned role.
    pub roles: Arc<dyn RoleRepository>,
    /// The REST catalogue, for the sensitive flag of a key.
    pub rest_permissions: Arc<dyn RestPermissionRepository>,
    /// The GraphQL catalogue, for the sensitive flag of a key.
    pub graphql_permissions: Arc<dyn GraphQlPermissionRepository>,
    /// The buffer that receives the rejected attempt of a refusal; the 403 never waits for the
    /// audit chain (FR-49).
    pub rejected_attempts: Arc<dyn RejectedAttemptLog>,
}

/// The machine-readable reason of the rejected audit record of a change of the gateway
/// configuration whose actor lacks the route key of a service.
const ROUTE_SCOPE_DENIED: &str = "route_scope.denied";

/// The audited action of the deletion of a role.
const ROLE_DELETE_ACTION: &str = "role.delete";

/// Why a guard refused a change.
#[derive(Debug)]
enum Denied {
    /// The actor lacks a grant key, or acts on an assignment of its own.
    Escalation,
    /// The actor lacks the spec key of the service.
    SpecScope,
    /// The actor holds neither `iam:route:{service}` nor `iam:route:*` for a service.
    RouteScope,
    /// The actor lacks `iam:route:anonymous`.
    AnonymousRoute,
    /// The actor lacks `iam:upstream:credentials`.
    ForwardCredentials,
}

impl Denied {
    /// The machine-readable reason of the rejected audit record.
    const fn reason(&self) -> &'static str {
        match self {
            Self::Escalation => EscalationDenied::CODE,
            Self::SpecScope => SpecScopeDenied::CODE,
            Self::RouteScope => ROUTE_SCOPE_DENIED,
            Self::AnonymousRoute => AnonymousRouteRefused::CODE,
            Self::ForwardCredentials => ForwardCredentialsRefused::CODE,
        }
    }
}

/// A unit of work that refuses the changes whose actor lacks the administrative rights they need.
#[derive(Debug)]
pub struct GuardedUnitOfWork {
    inner: Arc<dyn IamUnitOfWork>,
    reads: GuardReads,
    safeguard: Arc<AdministratorSafeguard>,
    clock: Arc<dyn Clock>,
}

impl GuardedUnitOfWork {
    /// A unit of work over `inner` that decides with the stores of `reads` and keeps the last
    /// administrator with `safeguard`.
    #[must_use]
    pub const fn new(
        inner: Arc<dyn IamUnitOfWork>,
        reads: GuardReads,
        safeguard: Arc<AdministratorSafeguard>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner,
            reads,
            safeguard,
            clock,
        }
    }

    async fn guarded_commit(
        &self,
        change: IamChange,
        write_mode: WriteMode,
    ) -> Result<ChangeReceipt, RepositoryError> {
        let Some(check) = change.guard().cloned() else {
            return self.inner.commit(change, write_mode).await;
        };
        // An IAM component acts without a rights check, but not without the safeguard.
        let change = match subject_of(&change.parts().audit.parts().actor) {
            Some(actor) => self.decided(change, &check, &actor).await?,
            None => change,
        };
        // The admission holds the lock of the administrator assignments until the commit ends.
        let _admission = self.admission(&check, &change).await?;
        self.inner.commit(change, write_mode).await
    }

    /// The change with the policy version that the decision read, once `check` lets `actor`
    /// through; otherwise the refusal is offered to the buffer.
    async fn decided(
        &self,
        change: IamChange,
        check: &GuardCheck,
        actor: &SubjectRef,
    ) -> Result<IamChange, RepositoryError> {
        let policy = self.reads.policy.read_subject_policy(actor).await?;
        let now = self.clock.now();
        if let Some(denied) = self.verdict(check, actor, &policy, now).await? {
            self.record_refusal(&change, &denied)?;
            return Err(RepositoryError::Forbidden);
        }
        Ok(change.expecting_policy_version(policy.policy_version()))
    }

    /// The permission of the safeguard of the last administrator for a change of an assignment,
    /// asked after the rights check so that a refusal for lack of rights comes first.
    async fn admission(
        &self,
        check: &GuardCheck,
        change: &IamChange,
    ) -> Result<Option<Admission>, RepositoryError> {
        let GuardCheck::AdministratorAssignment { held, attempt } = check else {
            return Ok(None);
        };
        let actor = &change.parts().audit.parts().actor;
        match self.safeguard.admit(held, actor, *attempt).await {
            Ok(admission) => Ok(Some(admission)),
            Err(IamError::LastAdministrator) => Err(RepositoryError::LastAdministrator),
            Err(IamError::Storage(source)) => Err(RepositoryError::Unavailable(source)),
            Err(other) => Err(RepositoryError::Unavailable(Box::new(other))),
        }
    }

    /// The reason the check refuses the change, none when it lets it through.
    async fn verdict(
        &self,
        check: &GuardCheck,
        actor: &SubjectRef,
        policy: &SubjectPolicy,
        now: SystemTime,
    ) -> Result<Option<Denied>, RepositoryError> {
        match check {
            GuardCheck::Spec {
                service,
                flag_downgrade,
            } => Ok(SpecScopeGuard::check(policy, now, service, *flag_downgrade)
                .err()
                .map(|_denied| Denied::SpecScope)),
            GuardCheck::RouteScope { services } => Ok(services
                .iter()
                .find(|service| RouteScopeGuard::check_policy(policy, now, service).is_err())
                .map(|_service| Denied::RouteScope)),
            GuardCheck::Route {
                services,
                anonymous_key,
            } => Ok(Self::route_verdict(policy, now, services, *anonymous_key)),
            GuardCheck::Upstream {
                services,
                credentials_key,
            } => Ok(Self::upstream_verdict(
                policy,
                now,
                services,
                *credentials_key,
            )),
            GuardCheck::Grants(grants) => {
                let granted = self.granted(grants).await?;
                Ok(EscalationGuard::check(policy, now, &granted)
                    .err()
                    .map(|_denied| Denied::Escalation))
            }
            GuardCheck::RoleDeletion { .. }
            | GuardCheck::Assignment { .. }
            | GuardCheck::AdministratorAssignment { .. } => {
                self.assignment_verdict(check, actor, policy, now).await
            }
        }
    }

    /// The reason the actor may not end or change the assignments that `check` names: an
    /// assignment of its own, then a grant key of the role that it lacks (FR-25).
    async fn assignment_verdict(
        &self,
        check: &GuardCheck,
        actor: &SubjectRef,
        policy: &SubjectPolicy,
        now: SystemTime,
    ) -> Result<Option<Denied>, RepositoryError> {
        let Some((subjects, role_id)) = assignments_named(check) else {
            return Ok(None);
        };
        let own = holds_assignment_of(actor, subjects.into_iter());
        if own {
            return Ok(Some(Denied::Escalation));
        }
        self.role_verdict(policy, now, role_id).await
    }

    /// The reason the actor lacks a grant key of the role (FR-25).
    async fn role_verdict(
        &self,
        policy: &SubjectPolicy,
        now: SystemTime,
        role_id: RoleId,
    ) -> Result<Option<Denied>, RepositoryError> {
        let grants = self.role_grants(role_id).await?;
        let granted = self.granted(&grants).await?;
        Ok(EscalationGuard::check(policy, now, &granted)
            .err()
            .map(|_denied| Denied::Escalation))
    }

    /// The reason a change of a route is refused: a service whose route key the actor lacks, then
    /// the anonymous key when the change needs it.
    fn route_verdict(
        policy: &SubjectPolicy,
        now: SystemTime,
        services: &[ServiceName],
        anonymous_key: bool,
    ) -> Option<Denied> {
        let scope = services
            .iter()
            .find(|service| RouteScopeGuard::check_policy(policy, now, service).is_err())
            .map(|_service| Denied::RouteScope);
        scope.or_else(|| {
            (anonymous_key && AnonymousRouteGuard::check_policy(policy, now).is_err())
                .then_some(Denied::AnonymousRoute)
        })
    }

    /// The reason a change of an upstream is refused: a service whose route key the actor lacks,
    /// then the credentials key when the change needs it.
    fn upstream_verdict(
        policy: &SubjectPolicy,
        now: SystemTime,
        services: &[ServiceName],
        credentials_key: bool,
    ) -> Option<Denied> {
        let scope = services
            .iter()
            .find(|service| RouteScopeGuard::check_policy(policy, now, service).is_err())
            .map(|_service| Denied::RouteScope);
        scope.or_else(|| {
            (credentials_key && ForwardCredentialsGuard::check_policy(policy, now).is_err())
                .then_some(Denied::ForwardCredentials)
        })
    }

    /// The grants of the role; none for a role that is unknown or deleted.
    async fn role_grants(&self, role_id: RoleId) -> Result<Vec<PermissionGrant>, RepositoryError> {
        Ok(self
            .reads
            .roles
            .find_by_id(role_id)
            .await?
            .map(|role| role.parts().grants.iter().cloned().collect())
            .unwrap_or_default())
    }

    /// The grants reduced to what the guard decides on, with the sensitive flag of the catalogue.
    async fn granted(
        &self,
        grants: &[PermissionGrant],
    ) -> Result<Vec<GrantedKey>, RepositoryError> {
        let sensitive = self.sensitive_keys(grants).await?;
        Ok(grants
            .iter()
            .map(|grant| {
                let flagged = matches!(grant, PermissionGrant::Key(key) if sensitive.contains(key));
                GrantedKey::of(grant, flagged)
            })
            .collect())
    }

    /// The exact catalogue keys among the grants whose entry is sensitive.
    async fn sensitive_keys(
        &self,
        grants: &[PermissionGrant],
    ) -> Result<BTreeSet<PermissionKey>, RepositoryError> {
        let mut sensitive = BTreeSet::new();
        for (service, (rest, graphql)) in catalogue_keys(grants) {
            if !rest.is_empty() {
                let entries = self
                    .reads
                    .rest_permissions
                    .find_by_keys(&service, &rest)
                    .await?;
                sensitive.extend(
                    entries
                        .iter()
                        .map(iam_domain::RestPermission::parts)
                        .filter(|parts| parts.flags.is_sensitive())
                        .map(|parts| parts.key.clone()),
                );
            }
            if !graphql.is_empty() {
                let entries = self
                    .reads
                    .graphql_permissions
                    .find_by_keys(&service, &graphql)
                    .await?;
                sensitive.extend(
                    entries
                        .iter()
                        .map(iam_domain::GraphQlPermission::parts)
                        .filter(|parts| parts.flags.is_sensitive())
                        .map(|parts| parts.key.clone()),
                );
            }
        }
        Ok(sensitive)
    }

    /// Offers the rejected attempt of the refused change to the buffer: the action, the target
    /// and the request of the change, and the reason of the guard. It never waits for the audit
    /// chain.
    fn record_refusal(&self, change: &IamChange, denied: &Denied) -> Result<(), RepositoryError> {
        let attempted = change.parts().audit.parts();
        self.reads.rejected_attempts.offer(RejectedAttempt {
            actor: attempted.actor.clone(),
            action: attempted.action.clone(),
            reason: AuditReason::new(denied.reason()).map_err(unusable)?,
            target: attempted.target.clone(),
            occurred_at: self.clock.now(),
            request_id: attempted.request_id.clone(),
        });
        Ok(())
    }

    /// Refuses the deletion of the role `role_id` by `actor` when it may not end the assignments
    /// of `subjects` or lacks a grant key of the role (FR-25): the check of
    /// [`GuardCheck::RoleDeletion`] for a deletion that is not committed through this unit of
    /// work, such as the bulk path, which records a pending operation. A refusal offers the
    /// rejected attempt (`role.delete`) to the buffer. An IAM component acts without a check.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Forbidden`] for a refusal, and the error of the policy read when the
    /// storage fails.
    ///
    /// The result is the policy version that the decision read, `None` for an IAM component,
    /// which is not checked: [`Self::confirm_role_deletion`] compares it after the operation is
    /// recorded.
    pub async fn check_role_deletion(
        &self,
        actor: &ActorRef,
        role_id: RoleId,
        subjects: Vec<SubjectRef>,
    ) -> Result<Option<PolicyVersion>, RepositoryError> {
        let Some(subject) = subject_of(actor) else {
            return Ok(None);
        };
        let policy = self.reads.policy.read_subject_policy(&subject).await?;
        let check = GuardCheck::RoleDeletion { role_id, subjects };
        let Some(denied) = self
            .verdict(&check, &subject, &policy, self.clock.now())
            .await?
        else {
            return Ok(Some(policy.policy_version()));
        };
        self.reads.rejected_attempts.offer(RejectedAttempt {
            actor: actor.clone(),
            action: AuditAction::new(ROLE_DELETE_ACTION).map_err(unusable)?,
            reason: AuditReason::new(denied.reason()).map_err(unusable)?,
            target: AuditTarget::new("role", &role_id.to_string()).map_err(unusable)?,
            occurred_at: self.clock.now(),
            request_id: None,
        });
        Err(RepositoryError::Forbidden)
    }

    /// Closes the window between [`Self::check_role_deletion`] and the recording of a bulk
    /// deletion: when the policy version of the actor is no longer `decided`, a change of its
    /// roles may have removed a grant key since, so the deletion is checked again against the
    /// current policy. The single-change path gets the same guarantee from
    /// `IamChange::expecting_policy_version` in its commit.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Forbidden`] when the current policy refuses the deletion, and the error
    /// of the policy read when the storage fails.
    pub async fn confirm_role_deletion(
        &self,
        actor: &ActorRef,
        role_id: RoleId,
        subjects: Vec<SubjectRef>,
        decided: Option<PolicyVersion>,
    ) -> Result<(), RepositoryError> {
        let (Some(decided), Some(subject)) = (decided, subject_of(actor)) else {
            return Ok(());
        };
        let current = self.reads.policy.read_subject_policy(&subject).await?;
        if current.policy_version() == decided {
            return Ok(());
        }
        self.check_role_deletion(actor, role_id, subjects)
            .await
            .map(|_version| ())
    }
}

/// The subjects whose assignments a check names, and the role of the assignments; none for a
/// check that names no assignment.
fn assignments_named(check: &GuardCheck) -> Option<(Vec<&SubjectRef>, RoleId)> {
    match check {
        GuardCheck::RoleDeletion { role_id, subjects } => {
            Some((subjects.iter().collect(), *role_id))
        }
        GuardCheck::Assignment { subject, role_id } => Some((vec![subject], *role_id)),
        GuardCheck::AdministratorAssignment { held, .. } => {
            Some((vec![&held.subject], held.role_id))
        }
        GuardCheck::Grants(_)
        | GuardCheck::Spec { .. }
        | GuardCheck::RouteScope { .. }
        | GuardCheck::Route { .. }
        | GuardCheck::Upstream { .. } => None,
    }
}

/// Whether one of `subjects` is the actor itself: no actor ends or changes an assignment of its
/// own (FR-25).
fn holds_assignment_of<'a>(
    actor: &SubjectRef,
    mut subjects: impl Iterator<Item = &'a SubjectRef>,
) -> bool {
    subjects.any(|subject| EscalationGuard::check_subject(actor, subject).is_err())
}

/// The subject that an actor acts as; an IAM component acts without a check.
pub(crate) fn subject_of(actor: &ActorRef) -> Option<SubjectRef> {
    match actor {
        ActorRef::User(id) => Some(SubjectRef::user(*id)),
        ActorRef::Service(name) => Some(SubjectRef::service(name.clone())),
        ActorRef::System(_) => None,
    }
}

/// The exact catalogue keys of the grants by service: the REST keys, then the GraphQL keys.
fn catalogue_keys(
    grants: &[PermissionGrant],
) -> BTreeMap<ServiceName, (Vec<PermissionKey>, Vec<PermissionKey>)> {
    let mut keys: BTreeMap<ServiceName, (Vec<PermissionKey>, Vec<PermissionKey>)> = BTreeMap::new();
    for grant in grants {
        if let PermissionGrant::Key(key) = grant {
            let entry = keys.entry(key.service().clone()).or_default();
            match key.kind() {
                PermissionKeyKind::Rest => entry.0.push(key.clone()),
                PermissionKeyKind::Gql => entry.1.push(key.clone()),
                PermissionKeyKind::Reserved => {}
            }
        }
    }
    keys
}

/// A value that breaks a domain invariant while the refusal is recorded is unusable data.
fn unusable(error: InvalidIamValue) -> RepositoryError {
    RepositoryError::Unavailable(Box::new(error))
}

#[async_trait::async_trait]
impl IamUnitOfWork for GuardedUnitOfWork {
    async fn commit(
        &self,
        change: IamChange,
        write_mode: WriteMode,
    ) -> Result<ChangeReceipt, RepositoryError> {
        self.guarded_commit(change, write_mode).await
    }
}

#[cfg(test)]
mod tests;
