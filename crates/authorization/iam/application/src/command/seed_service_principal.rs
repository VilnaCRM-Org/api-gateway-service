//! Gives a service principal one of the automation roles (Story 16.7, ADR 0036).

use std::sync::Arc;

use iam_domain::{
    AutomationRole, ChangeId, IamUnitOfWork, RoleId, RoleRepository, ServiceName, SubjectRef,
    UserRoleId, UserRoleRepository,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::system_role::{SystemRoleGrant, SystemRolePorts, grants_of};
use crate::error::IamError;

/// The audit action of the seed.
const AUDIT_ACTION: &str = "iam.bootstrap.principal";

/// The command that gives the service principal `principal` the system role of `role` at global
/// scope as `system:bootstrap`, creating the role first when it does not exist.
///
/// The caller chooses the identifiers; a receipt of `change_id` exists only when the command
/// changed something, because a principal that is seeded already is left as it is.
#[derive(Debug, Clone)]
pub struct SeedServicePrincipalCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// The identifier of the role when it is created.
    pub role_id: RoleId,
    /// The identifier of the assignment when it is created.
    pub user_role_id: UserRoleId,
    /// The service principal.
    pub principal: ServiceName,
    /// The role it gets.
    pub role: AutomationRole,
}

impl Command for SeedServicePrincipalCommand {
    type Error = IamError;
    const NAME: &'static str = "SeedServicePrincipalCommand";
}

/// Handles [`SeedServicePrincipalCommand`].
///
/// The role ends with exactly the grants of [`AutomationRole::grants`], whatever it held, and the
/// principal with one active global assignment of it that never expires. An assignment of another
/// role is not touched. The caller serializes concurrent runs.
#[derive(Debug)]
pub struct SeedServicePrincipalCommandHandler {
    ports: SystemRolePorts,
}

impl SeedServicePrincipalCommandHandler {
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

    async fn seed(&self, command: SeedServicePrincipalCommand) -> Result<(), IamError> {
        let grants = command
            .role
            .grants(&command.principal)
            .map_err(|error| IamError::Internal(Box::new(error)))?;
        let grant = SystemRoleGrant {
            change_id: command.change_id,
            role_id: command.role_id,
            user_role_id: command.user_role_id,
            role_name: command.role.role_name(&command.principal),
            description: command.role.description(),
            grants: grants_of(&grants)?,
            subject: SubjectRef::service(command.principal),
            action: AUDIT_ACTION,
        };
        let Some(role) = self.ports.find_role(&grant.role_name).await? else {
            return self.ports.assign(None, grant).await;
        };
        match self.ports.held(role.parts().id, &grant.subject).await? {
            None => self.ports.assign(Some(role), grant).await,
            Some(held) if held.parts().expires_at.is_some() => {
                self.ports.make_permanent(role, held, grant).await
            }
            Some(_held) => self.ports.converge(role, grant).await,
        }
    }
}

#[async_trait::async_trait]
impl CommandHandler<SeedServicePrincipalCommand> for SeedServicePrincipalCommandHandler {
    async fn handle(&self, command: SeedServicePrincipalCommand) -> Result<(), IamError> {
        self.seed(command).await
    }
}

#[cfg(test)]
mod tests;
