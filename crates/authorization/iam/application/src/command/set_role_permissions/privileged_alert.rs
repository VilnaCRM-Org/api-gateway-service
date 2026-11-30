//! The security alert of a role edit that adds privileged grants (FR-24, FR-26).

use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ActorRef, EventEnvelope, PermissionGrant, PermissionGrantSet, RoleId, RoleParts, UserRole,
    UserRoleId, UserRoleRepository, UserRoleStamp,
};
use shared_domain::UuidGenerator;

use crate::command::delete_role::MAX_REVOKED_ASSIGNMENTS;
use crate::command::role_deletion::{PAGE_LIMIT, page_query};
use crate::error::IamError;

/// Who edits the role and when, for the events of the alert.
pub(super) struct AlertStamp<'actor> {
    pub(super) actor: &'actor ActorRef,
    pub(super) occurred_at: SystemTime,
}

/// The wildcards and reserved keys that the replacement adds to the role, in order.
pub(super) fn added_privileged(
    before: &RoleParts,
    after: &PermissionGrantSet,
) -> Vec<PermissionGrant> {
    after
        .iter()
        .filter(|grant| grant.is_privileged() && !before.grants.contains(grant))
        .cloned()
        .collect()
}

/// The assignments of the role that are neither revoked nor expired at `now`.
///
/// # Errors
///
/// [`IamError::Conflict`] when the role has more of them than one change may alert.
pub(super) async fn active_assignments(
    user_roles: &Arc<dyn UserRoleRepository>,
    role_id: RoleId,
    now: SystemTime,
) -> Result<Vec<UserRole>, IamError> {
    let mut found = Vec::new();
    let mut after: Option<UserRoleId> = None;
    loop {
        let mut query = page_query(role_id, after, now);
        query.include_expired = false;
        let page = user_roles.find_page(&query).await?;
        let last = page.last().map(|user_role| user_role.parts().id);
        let full = u32::try_from(page.len()) == Ok(PAGE_LIMIT);
        found.extend(page);
        if found.len() > MAX_REVOKED_ASSIGNMENTS {
            return Err(IamError::Conflict);
        }
        match last {
            Some(id) if full => after = Some(id),
            _ => return Ok(found),
        }
    }
}

/// One `iam.privileged_role.assigned` envelope per assignment, each with its own event id.
///
/// # Errors
///
/// [`IamError`] when an event cannot be enveloped.
pub(super) fn alerts(
    ids: &dyn UuidGenerator,
    assignments: Vec<UserRole>,
    role: &RoleParts,
    keys: &[PermissionGrant],
    stamp: &AlertStamp<'_>,
) -> Result<Vec<EventEnvelope>, IamError> {
    let mut envelopes = Vec::new();
    for mut assignment in assignments {
        assignment.record_privileged_grants(
            role.name.clone(),
            keys.to_vec(),
            UserRoleStamp {
                event_id: ids.generate(),
                actor: stamp.actor.clone(),
                occurred_at: stamp.occurred_at,
            },
        );
        envelopes.extend(assignment.pull_envelopes()?);
    }
    Ok(envelopes)
}
