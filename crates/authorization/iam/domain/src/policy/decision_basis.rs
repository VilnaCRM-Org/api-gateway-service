//! What the verdict of an administrative-rights guard was decided on, so that the transaction of
//! the change can tell whether that verdict still holds when it commits (FR-24, FR-25).
//!
//! A guard decides against the policy of the actor (its assignments and the grants of their
//! roles), the catalogue flags of the keys it grants (moved only by an activation or a
//! retirement, which takes the next catalogue epoch) and, for a change of an assignment or the
//! deletion of a role, the grants of that role. The transaction compares exactly these with the
//! stored state under the lock of the policy epoch: a concurrent change of anything else, such as
//! another role or another administrator's assignment, leaves the verdict standing, while a change
//! of the actor's own rights refuses the change as a conflict.

use crate::policy::subject_policy::SubjectPolicy;
use crate::value_object::entity_version::EntityVersion;
use crate::value_object::identifier::RoleId;
use crate::value_object::policy_version::PolicyVersion;
use crate::value_object::subject::SubjectRef;

/// A role whose grants a verdict read, with the version it had then; `None` for a role that did
/// not exist or was deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleBasis {
    /// The role.
    pub role_id: RoleId,
    /// Its version when the verdict read it.
    pub version: Option<EntityVersion>,
}

/// The stored state that a guard verdict depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionBasis {
    actor: SubjectRef,
    policy: SubjectPolicy,
    roles: Vec<RoleBasis>,
}

impl DecisionBasis {
    /// The basis of a verdict for `actor` that read `policy`.
    #[must_use]
    pub const fn new(actor: SubjectRef, policy: SubjectPolicy) -> Self {
        Self {
            actor,
            policy,
            roles: Vec::new(),
        }
    }

    /// The same basis, whose verdict also read the grants of `role`.
    #[must_use]
    pub fn with_role(mut self, role: RoleBasis) -> Self {
        self.roles.push(role);
        self
    }

    /// The actor whose policy the verdict read.
    #[must_use]
    pub const fn actor(&self) -> &SubjectRef {
        &self.actor
    }

    /// The policy of the actor as the verdict read it.
    #[must_use]
    pub const fn policy(&self) -> &SubjectPolicy {
        &self.policy
    }

    /// The roles whose grants the verdict read, in the order it read them.
    #[must_use]
    pub fn roles(&self) -> &[RoleBasis] {
        &self.roles
    }

    /// The policy version the verdict read.
    #[must_use]
    pub const fn decided_version(&self) -> PolicyVersion {
        self.policy.policy_version()
    }

    /// Whether nothing at all changed since the verdict: the transaction locked the version the
    /// verdict read, so it needs no further read.
    #[must_use]
    pub fn is_current_at(&self, locked: PolicyVersion) -> bool {
        self.decided_version() == locked
    }

    /// Whether the stored state still gives the verdict what it read: `current` is the policy of
    /// the actor read under the lock of the policy epoch, and `roles` the versions of the roles of
    /// [`Self::roles`] read under the same lock, in the same order. The assignments, the grants of
    /// their roles, the catalogue epoch and the versions of the roles must all be unchanged; the
    /// policy version itself may have moved.
    #[must_use]
    pub fn is_confirmed_by(&self, current: &SubjectPolicy, roles: &[RoleBasis]) -> bool {
        self.policy.assignments() == current.assignments()
            && self.policy.role_sets() == current.role_sets()
            && self.policy.epoch().catalog_epoch() == current.epoch().catalog_epoch()
            && self.roles == roles
    }
}

#[cfg(test)]
mod tests;
