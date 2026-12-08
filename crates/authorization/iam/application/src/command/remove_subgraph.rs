//! Removes the subgraph registration of a service (ADR 0034, FR-7, FR-8).

use std::sync::Arc;

use iam_domain::{ActorRef, ChangeId, FederationStatement, ServiceName};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use super::register_subgraph::{
    AUDIT_KIND, RegistrationWrite, SubgraphChangePorts, commit_change, routing_summary,
};
use crate::compose_supergraph::RegistrationChange;
use crate::error::IamError;

/// The audit action of a removed subgraph registration.
const REMOVE_ACTION: &str = "subgraph.remove";

/// Removes the subgraph registration of `service`, as `actor`.
///
/// The caller chooses the identifier of the change; the command returns no data.
#[derive(Debug, Clone)]
pub struct RemoveSubgraphCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// Who removes the registration.
    pub actor: ActorRef,
    /// The service whose registration is removed.
    pub service: ServiceName,
}

impl Command for RemoveSubgraphCommand {
    type Error = IamError;
    const NAME: &'static str = "RemoveSubgraphCommand";
}

/// Handles [`RemoveSubgraphCommand`].
///
/// A service without a registration is [`IamError::NotFound`]. Otherwise, when the service has an
/// active GraphQL version, the supergraph is composed without it; a composition that fails is
/// [`IamError::CompositionFailed`] and changes nothing. It commits the deletion, the new active
/// supergraph if any and an audit record that names the service in one transaction, which takes the
/// next policy version and is guarded by the policy version read before the registration (FR-8): a
/// concurrent change that commits after that read, such as a first activation that composed the
/// removed registration, refuses the removal as a conflict. A registration removed concurrently is
/// not found either.
#[derive(Debug)]
pub struct RemoveSubgraphCommandHandler {
    ports: SubgraphChangePorts,
    clock: Arc<dyn Clock>,
    uuid_generator: Arc<dyn UuidGenerator>,
}

impl RemoveSubgraphCommandHandler {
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

    async fn remove(&self, command: RemoveSubgraphCommand) -> Result<(), IamError> {
        let locked = self.ports.policy_epochs.current().await?.version();
        let stored = self
            .ports
            .registrations
            .find(&command.service)
            .await?
            .ok_or(IamError::NotFound)?;
        let now = self.clock.now();
        let record = ChangeRecord {
            action: REMOVE_ACTION,
            kind: AUDIT_KIND,
            target_id: command.service.to_string(),
            actor: &command.actor,
            occurred_at: now,
            before: Some(routing_summary(&stored)),
            after: "removed".to_owned(),
            idempotency: None,
        };
        let audit = committed(self.uuid_generator.as_ref(), record)?;
        let write = RegistrationWrite {
            change: RegistrationChange::Removed(command.service.clone()),
            statement: FederationStatement::RemoveSubgraph(command.service),
            locked,
            sets_routing_url: false,
        };
        commit_change(&self.ports, command.change_id, write, audit, now).await
    }
}

#[async_trait::async_trait]
impl CommandHandler<RemoveSubgraphCommand> for RemoveSubgraphCommandHandler {
    async fn handle(&self, command: RemoveSubgraphCommand) -> Result<(), IamError> {
        self.remove(command).await
    }
}

#[cfg(test)]
mod tests;
