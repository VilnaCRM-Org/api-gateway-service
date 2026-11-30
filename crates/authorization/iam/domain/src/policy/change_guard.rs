//! `GuardCheck`: the administrative-rights check that a change asks the unit of work to run
//! against the stored policy before it commits (FR-24, FR-25, FR-30, FR-34).

use std::time::SystemTime;

use crate::user_role::UserRoleParts;
use crate::value_object::identifier::RoleId;
use crate::value_object::permission_grant::PermissionGrant;
use crate::value_object::service_name::ServiceName;
use crate::value_object::subject::SubjectRef;

/// What a change of an assignment does to it, for the safeguard of the last administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignmentAttempt {
    /// End the assignment.
    Revoke,
    /// Change the expiry to the given instant, or clear it.
    Expire(Option<SystemTime>),
}

/// What a change needs its actor to be allowed to do. The actor is the actor of the change's audit
/// record; an IAM component acts without a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardCheck {
    /// Add or remove these grants of the role `role_id`: `EscalationGuard` over the grants the
    /// change adds or removes, and never on a role the actor holds through an assignment that is
    /// neither revoked nor expired, because an administrator may not widen its own rights (FR-25).
    Grants {
        /// The role whose grants change.
        role_id: RoleId,
        /// The grants the change adds or removes.
        grants: Vec<PermissionGrant>,
    },
    /// Create, change or revoke the assignment of `role_id` to `subject`: `EscalationGuard` over
    /// every grant the role holds, and never on an assignment whose subject is the actor.
    Assignment {
        /// Who holds or would hold the role.
        subject: SubjectRef,
        /// The assigned role.
        role_id: RoleId,
    },
    /// Revoke or change the expiry of the assignment `held`: the check of
    /// [`GuardCheck::Assignment`] for its subject and role comes first, then the safeguard of the
    /// last active global administrator (FR-5, FR-25). The order keeps a caller without the grant
    /// keys from learning which assignment is the last administrator.
    AdministratorAssignment {
        /// The assignment as it was read.
        held: Box<UserRoleParts>,
        /// What the change does to it.
        attempt: AssignmentAttempt,
    },
    /// Delete the role `role_id`, which revokes the assignment of every one of `subjects`:
    /// `EscalationGuard` over every grant the role holds, and never over an assignment whose
    /// subject is the actor (FR-25).
    RoleDeletion {
        /// The deleted role.
        role_id: RoleId,
        /// The holders of the assignments the deletion revokes.
        subjects: Vec<SubjectRef>,
    },
    /// Load, activate or retire a specification of `service`: `SpecScopeGuard`.
    Spec {
        /// The service of the specification.
        service: ServiceName,
        /// Whether the change also needs `iam:grant:sensitive`: it confirms a flag downgrade, or
        /// renames a key onto a sensitive or always-audited one and so grants it.
        flag_downgrade: bool,
    },
    /// Create, change or delete an upstream or a route of these catalogue services:
    /// `RouteScopeGuard`, which needs `iam:route:{service}` or `iam:route:*` for each of them.
    RouteScope {
        /// The catalogue services of the entry before and after the change, each once.
        services: Vec<ServiceName>,
    },
    /// Create or change a route of these catalogue services: `RouteScopeGuard` for each of them,
    /// and `AnonymousRouteGuard` (`iam:route:anonymous`) when the change sets or changes the
    /// `anonymous` or `enforcement` flag.
    Route {
        /// The catalogue services of the route before and after the change, each once.
        services: Vec<ServiceName>,
        /// Whether the change needs `iam:route:anonymous`.
        anonymous_key: bool,
    },
    /// Create or change an upstream of these catalogue services: `RouteScopeGuard` for each of
    /// them, and `ForwardCredentialsGuard` (`iam:upstream:credentials`) when the change turns
    /// `forwardCredentials` on (FR-56).
    Upstream {
        /// The catalogue services of the upstream before and after the change, each once.
        services: Vec<ServiceName>,
        /// Whether the change needs `iam:upstream:credentials`.
        credentials_key: bool,
    },
}
