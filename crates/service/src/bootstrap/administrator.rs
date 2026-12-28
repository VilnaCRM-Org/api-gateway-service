//! The bootstrap of the first IAM administrator: the work of `service iam-bootstrap` (FR-5).

use std::sync::Arc;

use iam_application::{
    BootstrapIamCommand, BootstrapIamCommandHandler, IamError, SeedIamGatewayCommand,
    SeedIamGatewayCommandHandler, SeedMode, SeedServicePrincipalCommand,
    SeedServicePrincipalCommandHandler, SeedServiceUpstreamCommand,
    SeedServiceUpstreamCommandHandler,
};
use iam_domain::{
    AutomationRole, BOOTSTRAP_LOCK, ChangeId, RepositoryError, RoleId, RouteHost, RouteReview,
    ServiceName, SubjectRef, UpstreamName, UserRoleId,
};
use shared_domain::CommandHandler as _;

use super::{Adapters, BootstrapError, register_iam_specs};

/// Why the administrator could not be bootstrapped.
#[derive(Debug, thiserror::Error)]
pub enum AdministratorError {
    /// The bootstrap lock could not be taken.
    #[error("the bootstrap lock could not be taken: {0}")]
    Lock(#[source] RepositoryError),
    /// IAM's own specifications could not be registered.
    #[error("IAM's own specifications could not be registered: {0}")]
    Registration(#[source] BootstrapError),
    /// Another subject holds a permanent administrator assignment already, or the role or its
    /// assignment changed while the command ran: both are an [`IamError::Conflict`].
    #[error(
        "another subject holds a permanent assignment of iam-platform-admin, or the role or its assignment changed during the run; in the second case run the command again"
    )]
    AlreadyBootstrapped,
    /// The role or its assignment could not be created.
    #[error("the administrator could not be created: {0}")]
    Creation(#[source] IamError),
    /// The upstream `iam-control` or the routes of IAM's management API could not be written.
    #[error("the IAM upstream and routes could not be written: {0}")]
    GatewaySeed(#[source] IamError),
    /// A service principal could not get its role.
    #[error("the service principal {principal} could not be seeded: {error}")]
    Principal {
        /// The principal.
        principal: ServiceName,
        /// Why it was not seeded.
        #[source]
        error: IamError,
    },
    /// The upstream of a reviewed service could not be declared.
    #[error("the upstream {upstream} could not be declared: {error}")]
    Upstream {
        /// The name of the upstream.
        upstream: UpstreamName,
        /// Why it was not declared.
        #[source]
        error: IamError,
    },
}

/// Whether a run of the bootstrap changed anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bootstrapped {
    /// The run wrote the declared state.
    Now,
    /// The declared state was stored already.
    Before,
}

/// A service principal and the role the bootstrap gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalSeed {
    /// The service principal.
    pub principal: ServiceName,
    /// Its role.
    pub role: AutomationRole,
}

/// Creates the first administrator.
///
/// It takes a transaction-level advisory lock, registers IAM's
/// own specifications through [`register_iam_specs`], then creates the system role
/// `iam-platform-admin` with its keys and assigns it globally to `subject`, as
/// `system:bootstrap`. A repeat for the same subject changes nothing and answers
/// [`Bootstrapped::Before`]. Of two runs for two subjects that start together, the second finds the
/// assignment of the first and fails with [`AdministratorError::AlreadyBootstrapped`] without a
/// change.
///
/// # Errors
///
/// [`AdministratorError::Lock`] when the lock cannot be taken,
/// [`AdministratorError::Registration`] when the specifications cannot be registered,
/// [`AdministratorError::AlreadyBootstrapped`] when only other subjects hold a permanent global
/// assignment of the role, or when the role or its assignment changed during the run, and
/// [`AdministratorError::Creation`] for any other failure of the change.
pub async fn bootstrap_administrator(
    adapters: &Adapters,
    subject: SubjectRef,
) -> Result<Bootstrapped, AdministratorError> {
    bootstrap_with_routes(adapters, subject, None).await
}

/// Creates the first administrator and, when `iam_host` is given, seeds the IAM routes.
///
/// The administrator is created as [`bootstrap_administrator`] does; the upstream `iam-control`
/// and the routes of IAM's management API on that host are seeded under the same lock, as
/// `system:bootstrap`; an entry that exists is left as it is.
///
/// The seed follows the administrator, so a run that finds another administrator refuses before it
/// writes anything. A run that fails while it seeds leaves the administrator in place; the repair
/// of [`repair_gateway_routes`] and a repeat with the same arguments complete the seed.
///
/// # Errors
///
/// The errors of [`bootstrap_administrator`] and [`AdministratorError::GatewaySeed`] when the
/// seed cannot be written.
pub async fn bootstrap_with_routes(
    adapters: &Adapters,
    subject: SubjectRef,
    iam_host: Option<RouteHost>,
) -> Result<Bootstrapped, AdministratorError> {
    let _lock = adapters
        .startup_lock
        .acquire(BOOTSTRAP_LOCK)
        .await
        .map_err(AdministratorError::Lock)?;
    register_iam_specs(adapters)
        .await
        .map_err(AdministratorError::Registration)?;
    let handler = BootstrapIamCommandHandler::new(
        Arc::clone(&adapters.roles),
        Arc::clone(&adapters.user_roles),
        Arc::clone(&adapters.unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let change_id = ChangeId::from_uuid(adapters.uuid_generator.generate());
    let command = BootstrapIamCommand {
        change_id,
        role_id: RoleId::from_uuid(adapters.uuid_generator.generate()),
        user_role_id: UserRoleId::from_uuid(adapters.uuid_generator.generate()),
        subject,
    };
    handler.handle(command).await.map_err(refusal_of)?;
    let outcome = outcome_of(adapters, change_id)
        .await
        .map_err(AdministratorError::Creation)?;
    if let Some(host) = iam_host {
        seed_gateway(adapters, host, SeedMode::Seed).await?;
    }
    Ok(outcome)
}

/// Does the work of [`bootstrap_with_routes`] without an administrator.
///
/// It registers IAM's own specifications and, when `iam_host` is given, seeds the IAM routes, both
/// under the bootstrap lock. It neither creates the role `iam-platform-admin` nor reads or changes
/// an assignment of it, so it also succeeds where an administrator exists.
///
/// # Errors
///
/// [`AdministratorError::Lock`] when the lock cannot be taken,
/// [`AdministratorError::Registration`] when the specifications cannot be registered and
/// [`AdministratorError::GatewaySeed`] when the seed cannot be written.
pub async fn bootstrap_without_administrator(
    adapters: &Adapters,
    iam_host: Option<RouteHost>,
) -> Result<(), AdministratorError> {
    let _lock = adapters
        .startup_lock
        .acquire(BOOTSTRAP_LOCK)
        .await
        .map_err(AdministratorError::Lock)?;
    register_iam_specs(adapters)
        .await
        .map_err(AdministratorError::Registration)?;
    if let Some(host) = iam_host {
        seed_gateway(adapters, host, SeedMode::Seed).await?;
    }
    Ok(())
}

/// Gives every principal of `seeds` its role, under the bootstrap lock, and says for each whether
/// that changed anything.
///
/// IAM's own specifications must be registered, as [`bootstrap_with_routes`] does. Each principal
/// is a change of its own: a run that fails keeps the principals before the failure, and a repeat
/// seeds the others.
///
/// # Errors
///
/// [`AdministratorError::Lock`] when the lock cannot be taken and
/// [`AdministratorError::Principal`] for the first principal that cannot be seeded.
pub async fn seed_principals(
    adapters: &Adapters,
    seeds: &[PrincipalSeed],
) -> Result<Vec<Bootstrapped>, AdministratorError> {
    if seeds.is_empty() {
        return Ok(Vec::new());
    }
    let _lock = adapters
        .startup_lock
        .acquire(BOOTSTRAP_LOCK)
        .await
        .map_err(AdministratorError::Lock)?;
    let mut outcomes = Vec::new();
    for seed in seeds {
        let seeded = seed_principal(adapters, seed).await;
        outcomes.push(seeded.map_err(|error| AdministratorError::Principal {
            principal: seed.principal.clone(),
            error,
        })?);
    }
    Ok(outcomes)
}

/// Declares the upstream of every reviewed service, under the bootstrap lock.
///
/// Each upstream is a change of its own; one that has its reviewed state already is not changed.
///
/// # Errors
///
/// [`AdministratorError::Lock`] when the lock cannot be taken and
/// [`AdministratorError::Upstream`] for the first upstream that cannot be declared.
pub async fn seed_upstreams(
    adapters: &Adapters,
    review: &RouteReview,
) -> Result<(), AdministratorError> {
    let _lock = adapters
        .startup_lock
        .acquire(BOOTSTRAP_LOCK)
        .await
        .map_err(AdministratorError::Lock)?;
    let handler = SeedServiceUpstreamCommandHandler::new(
        Arc::clone(&adapters.upstreams),
        Arc::clone(&adapters.unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    for fields in review.upstreams() {
        let command = SeedServiceUpstreamCommand {
            fields: fields.clone(),
            iam_namespace: adapters.iam_namespace.clone(),
        };
        let upstream = fields.name().clone();
        handler
            .handle(command)
            .await
            .map_err(|error| AdministratorError::Upstream { upstream, error })?;
    }
    Ok(())
}

async fn seed_principal(
    adapters: &Adapters,
    seed: &PrincipalSeed,
) -> Result<Bootstrapped, IamError> {
    let handler = SeedServicePrincipalCommandHandler::new(
        Arc::clone(&adapters.roles),
        Arc::clone(&adapters.user_roles),
        Arc::clone(&adapters.unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let change_id = ChangeId::from_uuid(adapters.uuid_generator.generate());
    let command = SeedServicePrincipalCommand {
        change_id,
        role_id: RoleId::from_uuid(adapters.uuid_generator.generate()),
        user_role_id: UserRoleId::from_uuid(adapters.uuid_generator.generate()),
        principal: seed.principal.clone(),
        role: seed.role,
    };
    handler.handle(command).await?;
    outcome_of(adapters, change_id).await
}

/// Whether the change was committed: a command that found the declared state leaves no receipt.
async fn outcome_of(adapters: &Adapters, change_id: ChangeId) -> Result<Bootstrapped, IamError> {
    outcome_from(adapters.change_receipts.find(change_id).await)
}

fn outcome_from<T>(found: Result<T, RepositoryError>) -> Result<Bootstrapped, IamError> {
    match found {
        Ok(_receipt) => Ok(Bootstrapped::Now),
        Err(RepositoryError::NotFound) => Ok(Bootstrapped::Before),
        Err(error) => Err(IamError::from(error)),
    }
}

/// Restores the upstream `iam-control` and the IAM routes on `iam_host` to their seeded state.
///
/// The repair runs whether or not an administrator exists, under the bootstrap lock: an absent
/// entry is inserted and a changed one is updated, as a revocation-class change audited as
/// `system:bootstrap`.
///
/// # Errors
///
/// [`AdministratorError::Lock`] when the lock cannot be taken and
/// [`AdministratorError::GatewaySeed`] when an entry cannot be written.
pub async fn repair_gateway_routes(
    adapters: &Adapters,
    iam_host: RouteHost,
) -> Result<(), AdministratorError> {
    let _lock = adapters
        .startup_lock
        .acquire(BOOTSTRAP_LOCK)
        .await
        .map_err(AdministratorError::Lock)?;
    seed_gateway(adapters, iam_host, SeedMode::Repair).await
}

/// Seeds or repairs the upstream and the routes on `host`.
async fn seed_gateway(
    adapters: &Adapters,
    host: RouteHost,
    mode: SeedMode,
) -> Result<(), AdministratorError> {
    let handler = SeedIamGatewayCommandHandler::new(
        Arc::clone(&adapters.upstreams),
        Arc::clone(&adapters.routes),
        Arc::clone(&adapters.unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    handler
        .handle(SeedIamGatewayCommand {
            host,
            namespace: adapters.iam_namespace.clone(),
            mode,
        })
        .await
        .map_err(AdministratorError::GatewaySeed)
}

/// The error of a bootstrap whose change failed: a conflict means another administrator exists.
fn refusal_of(error: IamError) -> AdministratorError {
    if matches!(error, IamError::Conflict) {
        AdministratorError::AlreadyBootstrapped
    } else {
        AdministratorError::Creation(error)
    }
}

#[cfg(test)]
mod tests;
