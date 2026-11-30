//! Keeps at least one active global administrator: the use cases that revoke or shorten an
//! administrator assignment ask it first (FR-5).

use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ADMINISTRATORS_LOCK, ActorRef, AssignmentAttempt, AuditAction, AuditReason, AuditTarget,
    LastAdministratorGuard, LastAdministratorRefused, LockGuard, RejectedAttempt,
    RejectedAttemptLog, RoleParts, RoleRepository, StartupLock, UserRoleId, UserRolePageQuery,
    UserRoleParts, UserRoleRepository,
};
use shared_domain::Clock;

use crate::error::IamError;

/// The audit action of a refused revocation.
const REVOKE_ACTION: &str = "user_role.revoke";

/// The audit action of a refused change of the expiry.
const UPDATE_ACTION: &str = "user_role.update";

/// The reason that a refusal records.
const REASON: &str = "last_administrator";

/// The number of assignments that one read of the other administrators asks for.
const PAGE: u32 = 100;

/// The audited action of the refusal of `attempt`.
const fn action_of(attempt: AssignmentAttempt) -> &'static str {
    match attempt {
        AssignmentAttempt::Revoke => REVOKE_ACTION,
        AssignmentAttempt::Expire(_) => UPDATE_ACTION,
    }
}

/// Whether the guard lets `attempt` through when `others` administrators stay active.
fn check_attempt(
    attempt: AssignmentAttempt,
    guard: LastAdministratorGuard,
    assignment: &UserRoleParts,
    others: usize,
) -> Result<(), LastAdministratorRefused> {
    match attempt {
        AssignmentAttempt::Revoke => guard.check_revocation(others),
        AssignmentAttempt::Expire(new) => guard.check_expiry(assignment.expires_at, new, others),
    }
}

/// The permission to commit a change of an administrator assignment; it holds the lock that
/// serializes such changes until it is dropped, so two administrators cannot revoke each other at
/// the same time.
#[derive(Debug)]
pub struct Admission {
    _lock: Option<Box<dyn LockGuard>>,
}

/// The ports that the safeguard reads and writes besides the clock and the identifier source.
#[derive(Debug, Clone)]
pub struct SafeguardPorts {
    /// The roles.
    pub roles: Arc<dyn RoleRepository>,
    /// The assignments.
    pub user_roles: Arc<dyn UserRoleRepository>,
    /// The buffer that receives the refusal; the answer never waits for the audit chain (FR-49).
    pub rejected_attempts: Arc<dyn RejectedAttemptLog>,
    /// The cross-instance lock that serializes the changes of administrator assignments.
    pub startup_lock: Arc<dyn StartupLock>,
}

/// Decides whether an assignment may be revoked or given an earlier expiry without leaving the
/// platform without an active global administrator, and audits the refusal.
#[derive(Debug)]
pub struct AdministratorSafeguard {
    roles: Arc<dyn RoleRepository>,
    user_roles: Arc<dyn UserRoleRepository>,
    rejected_attempts: Arc<dyn RejectedAttemptLog>,
    startup_lock: Arc<dyn StartupLock>,
    clock: Arc<dyn Clock>,
}

impl AdministratorSafeguard {
    /// A safeguard over its ports and the clock.
    #[must_use]
    pub fn new(ports: SafeguardPorts, clock: Arc<dyn Clock>) -> Self {
        Self {
            roles: ports.roles,
            user_roles: ports.user_roles,
            rejected_attempts: ports.rejected_attempts,
            startup_lock: ports.startup_lock,
            clock,
        }
    }

    /// The permission to revoke `assignment` as `actor`.
    ///
    /// # Errors
    ///
    /// [`IamError::LastAdministrator`] when it is the last active global administrator assignment
    /// (the refusal is audited as `user_role.revoke` rejected with the reason
    /// `last_administrator`), and [`IamError::Storage`] when the storage fails.
    pub async fn admit_revocation(
        &self,
        assignment: &UserRoleParts,
        actor: &ActorRef,
    ) -> Result<Admission, IamError> {
        self.admit(assignment, actor, AssignmentAttempt::Revoke)
            .await
    }

    /// The permission to change the expiry of `assignment` to `expires_at` as `actor`.
    ///
    /// # Errors
    ///
    /// [`IamError::LastAdministrator`] when it would end the last active global administrator
    /// assignment earlier (audited as `user_role.update` rejected), and [`IamError::Storage`] when
    /// the storage fails.
    pub async fn admit_expiry(
        &self,
        assignment: &UserRoleParts,
        expires_at: Option<SystemTime>,
        actor: &ActorRef,
    ) -> Result<Admission, IamError> {
        self.admit(assignment, actor, AssignmentAttempt::Expire(expires_at))
            .await
    }

    /// The permission to make `attempt` on `assignment` as `actor`.
    ///
    /// # Errors
    ///
    /// [`IamError::LastAdministrator`] when the attempt would end the last active global
    /// administrator assignment (the refusal is offered to the buffer of rejected attempts), and
    /// [`IamError::Storage`] when the storage fails.
    pub async fn admit(
        &self,
        assignment: &UserRoleParts,
        actor: &ActorRef,
        attempt: AssignmentAttempt,
    ) -> Result<Admission, IamError> {
        let Some(role) = self.roles.find_by_id(assignment.role_id).await? else {
            return Ok(Admission { _lock: None });
        };
        let now = self.clock.now();
        let guard = LastAdministratorGuard::of(role.parts(), assignment, now);
        if !guard.protects() {
            return Ok(Admission { _lock: None });
        }
        let lock = self.startup_lock.acquire(ADMINISTRATORS_LOCK).await?;
        let others = self
            .has_other_administrator(role.parts(), assignment.id, now)
            .await?;
        if check_attempt(attempt, guard, assignment, usize::from(others)).is_err() {
            self.record_refusal(assignment, actor, attempt)?;
            return Err(IamError::LastAdministrator);
        }
        Ok(Admission { _lock: Some(lock) })
    }

    /// Whether an assignment of the role other than `excluded` is active and global at `now`.
    async fn has_other_administrator(
        &self,
        role: &RoleParts,
        excluded: UserRoleId,
        now: SystemTime,
    ) -> Result<bool, IamError> {
        let mut after = None;
        loop {
            let query = UserRolePageQuery {
                limit: PAGE,
                after,
                subject_kind: None,
                subject_id: None,
                role_id: Some(role.id),
                project_id: None,
                include_expired: false,
                now,
            };
            let page = self.user_roles.find_page(&query).await?;
            if page.iter().any(|user_role| {
                LastAdministratorGuard::is_other_administrator(user_role.parts(), excluded, now)
            }) {
                return Ok(true);
            }
            let full = u32::try_from(page.len()).is_ok_and(|length| length >= PAGE);
            match page.last() {
                Some(last) if full => after = Some(last.parts().id),
                _ => return Ok(false),
            }
        }
    }

    /// Offers the rejected attempt of the refusal to the buffer; it never waits for the audit
    /// chain.
    fn record_refusal(
        &self,
        assignment: &UserRoleParts,
        actor: &ActorRef,
        attempt: AssignmentAttempt,
    ) -> Result<(), IamError> {
        self.rejected_attempts.offer(RejectedAttempt {
            actor: actor.clone(),
            action: AuditAction::new(action_of(attempt))?,
            reason: AuditReason::new(REASON)?,
            target: AuditTarget::new("user_role", &assignment.id.to_string())?,
            occurred_at: self.clock.now(),
            request_id: None,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
