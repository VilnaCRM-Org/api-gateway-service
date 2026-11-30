//! The audited refusal of a change of a system role (FR-22, FR-49).
//!
//! The answer is 403, and the refusal is offered to the bounded buffer of rejected attempts, so
//! the answer never waits for the chain-head lock of the audit log.

use std::time::SystemTime;

use iam_domain::{
    ActorRef, AuditAction, AuditReason, AuditTarget, RejectedAttempt, RejectedAttemptLog,
    RoleChangeRefused, RoleId,
};

use crate::error::IamError;

/// The change of a role that was attempted.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoleAttempt<'a> {
    /// The audited action that was attempted, such as `role.update`.
    pub action: &'static str,
    /// The role it was aimed at.
    pub role_id: RoleId,
    /// Who attempted it.
    pub actor: &'a ActorRef,
    /// When it was attempted, from the `Clock` port.
    pub occurred_at: SystemTime,
}

/// The result with its refusal turned into the error that answers the caller; a refusal because
/// the role is a system role is offered to the buffer of rejected attempts first.
///
/// # Errors
///
/// [`IamError::Forbidden`] for a system role and the mapped error of every other refusal;
/// [`IamError::Internal`] when a value of the record breaks an invariant of the domain.
pub(crate) fn audited<T>(
    log: &dyn RejectedAttemptLog,
    result: Result<T, RoleChangeRefused>,
    attempt: RoleAttempt<'_>,
) -> Result<T, IamError> {
    match result {
        Err(RoleChangeRefused::SystemRole) => Err(refuse_system_role(log, attempt)),
        other => other.map_err(IamError::from),
    }
}

/// Offers the refusal of a change of a system role to the buffer and returns the error that
/// answers the caller: [`IamError::Forbidden`].
pub(crate) fn refuse_system_role(
    log: &dyn RejectedAttemptLog,
    attempt: RoleAttempt<'_>,
) -> IamError {
    match rejected(attempt) {
        Ok(rejected) => {
            log.offer(rejected);
            IamError::Forbidden
        }
        Err(error) => error,
    }
}

/// The rejected attempt that the refusal records.
fn rejected(attempt: RoleAttempt<'_>) -> Result<RejectedAttempt, IamError> {
    Ok(RejectedAttempt {
        actor: attempt.actor.clone(),
        action: AuditAction::new(attempt.action)?,
        reason: AuditReason::new(RoleChangeRefused::SystemRole.code())?,
        target: AuditTarget::new("role", &attempt.role_id.to_string())?,
        occurred_at: attempt.occurred_at,
        request_id: None,
    })
}

#[cfg(test)]
mod tests;
