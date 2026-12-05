//! Registers a service as a Federation v2 subgraph with its routing URL (ADR 0034, FR-7, FR-8).

use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, EntityVersion, FederationStatement,
    IamChange, IamChangeParts, IamUnitOfWork, InvalidRoutingUrl, PolicyEpochRepository,
    PolicyVersion, RoutingUrl, SecurityAuditEvent, ServiceName, SubgraphRegistration,
    SubgraphRegistrationParts, SubgraphRegistrationRepository, WriteMode,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use crate::compose_supergraph::{ComposeSupergraph, RegistrationChange};
use crate::error::IamError;

/// The audit action of a registered subgraph.
const REGISTER_ACTION: &str = "subgraph.register";

/// The kind of the target of the audit records of the subgraph registrations.
pub(crate) const AUDIT_KIND: &str = "subgraph";

/// Registers `service` as a subgraph with `routing_url`, or replaces the routing URL of its
/// registration, as `actor`.
///
/// A registration with the same routing URL changes nothing. The caller chooses the identifier of
/// the change; the command returns no data.
#[derive(Debug, Clone)]
pub struct RegisterSubgraphCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// Who registers the subgraph.
    pub actor: ActorRef,
    /// The registered service.
    pub service: ServiceName,
    /// The URL the federation router calls for the subgraph.
    pub routing_url: String,
}

impl Command for RegisterSubgraphCommand {
    type Error = IamError;
    const NAME: &'static str = "RegisterSubgraphCommand";
}

/// The ports that a change of a subgraph registration reads and writes.
#[derive(Debug, Clone)]
pub struct SubgraphChangePorts {
    /// The stored registrations.
    pub registrations: Arc<dyn SubgraphRegistrationRepository>,
    /// Commits the change.
    pub unit_of_work: Arc<dyn IamUnitOfWork>,
    /// The composition of the supergraph with the registration change substituted.
    pub supergraph: Arc<ComposeSupergraph>,
    /// The current policy epoch, which guards a change that composes a supergraph.
    pub policy_epochs: Arc<dyn PolicyEpochRepository>,
}

/// Handles [`RegisterSubgraphCommand`].
///
/// It refuses a routing URL that breaks its rule as a violation of `routingUrl`. A registration
/// with the same routing URL returns without a write. Otherwise, when the service has an active
/// GraphQL version, the supergraph is composed with the registration substituted; a composition
/// that fails is [`IamError::CompositionFailed`] and changes nothing. It commits the registration,
/// the new active supergraph if any and an audit record that names the service in one
/// transaction; a change that composes a supergraph takes the next policy version and is guarded
/// by the policy version it was composed against.
#[derive(Debug)]
pub struct RegisterSubgraphCommandHandler {
    ports: SubgraphChangePorts,
    clock: Arc<dyn Clock>,
    uuid_generator: Arc<dyn UuidGenerator>,
}

impl RegisterSubgraphCommandHandler {
    /// A handler over the ports, the clock and the identifier source.
    #[must_use]
    pub const fn new(
        ports: SubgraphChangePorts,
        clock: Arc<dyn Clock>,
        uuid_generator: Arc<dyn UuidGenerator>,
    ) -> Self {
        Self {
            ports,
            clock,
            uuid_generator,
        }
    }

    async fn register(&self, command: RegisterSubgraphCommand) -> Result<(), IamError> {
        let routing_url = RoutingUrl::new(&command.routing_url).map_err(invalid_routing_url)?;
        let stored = self.ports.registrations.find(&command.service).await?;
        if stored
            .as_ref()
            .is_some_and(|stored| stored.parts().routing_url == routing_url)
        {
            return Ok(());
        }
        let now = self.clock.now();
        let before = stored.as_ref().map(routing_summary);
        let registration = match stored {
            Some(stored) => stored.with_routing_url(routing_url, now),
            None => new_registration(command.service, routing_url, now),
        };
        let record = ChangeRecord {
            action: REGISTER_ACTION,
            kind: AUDIT_KIND,
            target_id: registration.parts().service.to_string(),
            actor: &command.actor,
            occurred_at: now,
            before,
            after: routing_summary(&registration),
            idempotency: None,
        };
        let audit = committed(self.uuid_generator.as_ref(), record)?;
        let change = RegistrationChange::Saved(registration.clone());
        let statement = FederationStatement::SaveSubgraph(registration);
        commit_change(
            &self.ports,
            command.change_id,
            (change, statement),
            audit,
            now,
        )
        .await
    }
}

/// A registration of `service` first made at `at`.
const fn new_registration(
    service: ServiceName,
    routing_url: RoutingUrl,
    at: SystemTime,
) -> SubgraphRegistration {
    SubgraphRegistration::restore(SubgraphRegistrationParts {
        service,
        routing_url,
        created_at: at,
        updated_at: at,
    })
}

/// The audit summary of a registration: its routing URL.
pub(crate) fn routing_summary(registration: &SubgraphRegistration) -> String {
    format!("routingUrl={}", registration.parts().routing_url)
}

/// The violation of a routing URL that breaks its rule.
fn invalid_routing_url(error: InvalidRoutingUrl) -> IamError {
    IamError::invalid_property(
        InvalidRoutingUrl::PROPERTY_PATH,
        &error.to_string(),
        error.code(),
    )
}

/// Composes the supergraph with the registration change substituted and commits the change: the
/// federation statement, the new active supergraph if any and the audit record.
///
/// # Errors
///
/// [`IamError::CompositionFailed`] when the subgraphs do not compose, the errors of the
/// composition and of the unit of work otherwise.
pub(crate) async fn commit_change(
    ports: &SubgraphChangePorts,
    change_id: ChangeId,
    (change, statement): (RegistrationChange, FederationStatement),
    audit: SecurityAuditEvent,
    at: SystemTime,
) -> Result<(), IamError> {
    let locked = ports.policy_epochs.current().await?.version();
    let supergraph = ports.supergraph.registration_statement(&change, at).await?;
    let change = registration_change(change_id, statement, audit, supergraph, locked)?;
    ports
        .unit_of_work
        .commit(change, WriteMode::Published)
        .await?;
    Ok(())
}

/// The change that writes `statement`: with a composed supergraph it affects decisions, is guarded
/// by the policy version `locked` and activates the supergraph; without one it affects none.
fn registration_change(
    change_id: ChangeId,
    statement: FederationStatement,
    audit: SecurityAuditEvent,
    supergraph: Option<ChangeStatement>,
    locked: PolicyVersion,
) -> Result<IamChange, IamError> {
    let write = ChangeStatement::SaveFederation(Box::new(statement));
    let (effect, statements) = match supergraph {
        Some(activation) => (
            DecisionEffect::Affected,
            vec![
                ChangeStatement::ExpectPolicyVersion(locked),
                write,
                activation,
            ],
        ),
        None => (DecisionEffect::Unaffected, vec![write]),
    };
    Ok(IamChange::new(IamChangeParts {
        change_id,
        effect,
        statements,
        events: Vec::new(),
        audit,
        entity_version: EntityVersion::INITIAL,
        idempotency: None,
    })?)
}

#[async_trait::async_trait]
impl CommandHandler<RegisterSubgraphCommand> for RegisterSubgraphCommandHandler {
    async fn handle(&self, command: RegisterSubgraphCommand) -> Result<(), IamError> {
        self.register(command).await
    }
}

#[cfg(test)]
mod tests;
