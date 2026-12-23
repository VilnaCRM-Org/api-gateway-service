//! Creates the first IAM administrator: the system role `iam-platform-admin` with its keys and its
//! global assignment to one subject (FR-5).

use std::sync::Arc;

use iam_domain::{
    ChangeId, IamUnitOfWork, LastAdministratorGuard, PlatformAdministrator, RoleId, RoleRepository,
    SubjectRef, UserRoleId, UserRoleRepository,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::system_role::{SystemRoleGrant, SystemRolePorts, grants_of};
use crate::error::IamError;

/// The audit action of the bootstrap.
const AUDIT_ACTION: &str = "iam.bootstrap";

/// The description of the system role.
const ROLE_DESCRIPTION: &str = "Administers IAM and holds every reserved key.";

/// The command that gives `subject` the role `iam-platform-admin` at global scope as
/// `system:bootstrap`, creating the role first when it does not exist.
///
/// The caller chooses the identifiers of the change, of the role (used when the role does not
/// exist yet) and of the assignment; the command returns no data.
#[derive(Debug, Clone)]
pub struct BootstrapIamCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// The identifier of the role when it is created.
    pub role_id: RoleId,
    /// The identifier of the new assignment.
    pub user_role_id: UserRoleId,
    /// The first administrator: a user or a service principal.
    pub subject: SubjectRef,
}

impl Command for BootstrapIamCommand {
    type Error = IamError;
    const NAME: &'static str = "BootstrapIamCommand";
}

/// Handles [`BootstrapIamCommand`].
///
/// It refuses with [`IamError::Conflict`] when the administrator role is assigned at global scope
/// to others only, and commits nothing when the subject of the command holds such an assignment
/// already. Otherwise it commits, in one transaction, the insert of the role with
/// its grants (or the replacement of the grants of a role that exists with others), the insert of
/// the assignment, their events, including the alert of the privileged assignment, and one
/// audit record with the actor `system:bootstrap`. The caller serializes concurrent runs.
#[derive(Debug)]
pub struct BootstrapIamCommandHandler {
    ports: SystemRolePorts,
}

impl BootstrapIamCommandHandler {
    /// A handler over the role and assignment repositories, the unit of work, the clock and the
    /// identifier source.
    #[must_use]
    pub const fn new(
        roles: Arc<dyn RoleRepository>,
        user_roles: Arc<dyn UserRoleRepository>,
        unit_of_work: Arc<dyn IamUnitOfWork>,
        clock: Arc<dyn Clock>,
        uuid_generator: Arc<dyn UuidGenerator>,
    ) -> Self {
        Self {
            ports: SystemRolePorts {
                roles,
                user_roles,
                unit_of_work,
                clock,
                uuid_generator,
            },
        }
    }

    async fn bootstrap(&self, command: BootstrapIamCommand) -> Result<(), IamError> {
        let existing = self
            .ports
            .find_role(PlatformAdministrator::ROLE_NAME)
            .await?;
        if let Some(role) = &existing {
            let administrators = self
                .administrators(role.parts().id, command.user_role_id)
                .await?;
            if administrators.contains(&command.subject) {
                return Ok(());
            }
            if !administrators.is_empty() {
                return Err(IamError::Conflict);
            }
        }
        let grant = SystemRoleGrant {
            change_id: command.change_id,
            role_id: command.role_id,
            user_role_id: command.user_role_id,
            role_name: PlatformAdministrator::ROLE_NAME.to_owned(),
            description: ROLE_DESCRIPTION,
            grants: grants_of(&PlatformAdministrator::GRANTS)?,
            subject: command.subject,
            action: AUDIT_ACTION,
        };
        self.ports.assign(existing, grant).await
    }

    /// The subjects of the assignments of the role other than `fresh` that are active at global
    /// scope now and never expire.
    async fn administrators(
        &self,
        role_id: RoleId,
        fresh: UserRoleId,
    ) -> Result<Vec<SubjectRef>, IamError> {
        let now = self.ports.clock.now();
        let assignments = self.ports.assignments(role_id, None, false).await?;
        Ok(assignments
            .into_iter()
            .filter(|user_role| {
                LastAdministratorGuard::is_other_administrator(user_role.parts(), fresh, now)
            })
            .map(|user_role| user_role.parts().subject.clone())
            .collect())
    }
}

#[async_trait::async_trait]
impl CommandHandler<BootstrapIamCommand> for BootstrapIamCommandHandler {
    async fn handle(&self, command: BootstrapIamCommand) -> Result<(), IamError> {
        self.bootstrap(command).await
    }
}

#[cfg(test)]
mod tests;
