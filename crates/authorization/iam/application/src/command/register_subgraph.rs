//! Registers a service as a Federation v2 subgraph with its routing URL and, optionally, the gateway
//! upstream that serves it (ADR 0034, FR-7, FR-8, FR-26).

use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, EntityVersion, FederationStatement,
    GatewayPrecondition, IamChange, IamChangeParts, IamUnitOfWork, InvalidRoutingUrl,
    InvalidSubgraphPath, PolicyEpochRepository, PolicyVersion, RoutingUrl, SecurityAuditEvent,
    ServiceName, SubgraphBinding, SubgraphRegistration, SubgraphRegistrationParts,
    SubgraphRegistrationRepository, UpstreamId, UpstreamRepository, WriteMode,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use crate::compose_supergraph::{ComposeSupergraph, RegistrationChange};
use crate::error::IamError;

/// The audit action of a registered subgraph.
const REGISTER_ACTION: &str = "subgraph.register";

/// The kind of the target of the audit records of the subgraph registrations.
pub(crate) const AUDIT_KIND: &str = "subgraph";

/// Registers `service` as a subgraph with `routing_url` and the binding that `upstream_id` and
/// `path` name, or replaces the routing URL and the binding of its registration, as `actor`.
///
/// A registration with the same routing URL and binding changes nothing. The caller chooses the
/// identifier of the change; the command returns no data.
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
    /// The gateway upstream that serves the subgraph; `None` leaves the subgraph unbound.
    pub upstream_id: Option<UpstreamId>,
    /// The absolute path at which the upstream serves the subgraph; `/graphql` when `None` and
    /// an upstream is named.
    pub path: Option<String>,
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
    /// The gateway upstreams that a binding names.
    pub upstreams: Arc<dyn UpstreamRepository>,
}

/// Handles [`RegisterSubgraphCommand`].
///
/// It refuses a routing URL that breaks its rule as a violation of `routingUrl`, a path that is
/// not absolute or that comes without an upstream as a violation of `path`, and an upstream that
/// is not stored or serves another catalogue service as a violation of `upstreamId`. A
/// registration with the same routing URL and binding returns without a write. Otherwise, when
/// the service has an active GraphQL version, the supergraph is composed with the registration
/// substituted; a composition that fails is [`IamError::CompositionFailed`] and changes nothing.
/// It commits the registration, the new active supergraph if any and an audit record that names
/// the service in one transaction; a change that composes a supergraph takes the next policy
/// version and is guarded by the policy version it was composed against.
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
        let binding = SubgraphBinding::from_request(command.upstream_id, command.path.as_deref())
            .map_err(invalid_path)?;
        if let Some(binding) = &binding {
            self.admit_upstream(binding, &command.service).await?;
        }
        let stored = self.ports.registrations.find(&command.service).await?;
        if stored
            .as_ref()
            .is_some_and(|stored| unchanged(stored.parts(), &routing_url, binding.as_ref()))
        {
            return Ok(());
        }
        let now = self.clock.now();
        let before = stored.as_ref().map(routing_summary);
        let rebinds = changes_binding(stored.as_ref(), binding.as_ref());
        let registration = match stored {
            Some(stored) => stored
                .with_routing_url(routing_url, now)
                .with_binding(binding, now),
            None => new_registration(command.service, routing_url, binding, now),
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
        let write = RegistrationWrite {
            change: RegistrationChange::Saved(registration.clone()),
            statement: FederationStatement::SaveSubgraph(registration),
            rebinds,
        };
        commit_change(&self.ports, command.change_id, write, audit, now).await
    }

    /// Lets a binding through when its upstream is stored, is not deleted and serves the
    /// catalogue service of the registered service.
    ///
    /// # Errors
    ///
    /// [`IamError::Invalid`] with a violation of `upstreamId`, the storage failure of the read.
    async fn admit_upstream(
        &self,
        binding: &SubgraphBinding,
        service: &ServiceName,
    ) -> Result<(), IamError> {
        let upstream = self
            .ports
            .upstreams
            .find_by_id(binding.upstream_id)
            .await?
            .ok_or_else(|| {
                IamError::invalid_property(
                    UPSTREAM_PROPERTY,
                    "This value is not a stored upstream.",
                    "exists",
                )
            })?;
        if upstream.parts().settings.catalog_service() != service {
            return Err(IamError::invalid_property(
                UPSTREAM_PROPERTY,
                "This upstream serves another catalogue service than the subgraph.",
                "service_mismatch",
            ));
        }
        Ok(())
    }
}

/// The property that names the upstream of a binding.
const UPSTREAM_PROPERTY: &str = "upstreamId";

/// Whether a stored registration already has the routing URL and the binding.
fn unchanged(
    stored: &SubgraphRegistrationParts,
    routing_url: &RoutingUrl,
    binding: Option<&SubgraphBinding>,
) -> bool {
    stored.routing_url == *routing_url && stored.binding.as_ref() == binding
}

/// Whether `binding` differs from the binding of the stored registration, if any.
fn changes_binding(
    stored: Option<&SubgraphRegistration>,
    binding: Option<&SubgraphBinding>,
) -> bool {
    stored.and_then(|stored| stored.parts().binding.as_ref()) != binding
}

/// A registration of `service` first made at `at`.
const fn new_registration(
    service: ServiceName,
    routing_url: RoutingUrl,
    binding: Option<SubgraphBinding>,
    at: SystemTime,
) -> SubgraphRegistration {
    SubgraphRegistration::restore(SubgraphRegistrationParts {
        service,
        routing_url,
        binding,
        created_at: at,
        updated_at: at,
    })
}

/// The audit summary of a registration: its routing URL, then the upstream and the path of its
/// binding, if any.
pub(crate) fn routing_summary(registration: &SubgraphRegistration) -> String {
    let parts = registration.parts();
    parts.binding.as_ref().map_or_else(
        || format!("routingUrl={}", parts.routing_url),
        |binding| {
            format!(
                "routingUrl={} upstreamId={} path={}",
                parts.routing_url, binding.upstream_id, binding.path
            )
        },
    )
}

/// The violation of a path that breaks its rule.
fn invalid_path(error: InvalidSubgraphPath) -> IamError {
    IamError::invalid_property(
        InvalidSubgraphPath::PROPERTY_PATH,
        &error.to_string(),
        error.code(),
    )
}

/// The violation of a routing URL that breaks its rule.
fn invalid_routing_url(error: InvalidRoutingUrl) -> IamError {
    IamError::invalid_property(
        InvalidRoutingUrl::PROPERTY_PATH,
        &error.to_string(),
        error.code(),
    )
}

/// A write of a subgraph registration: the change a composition substitutes, the statement that
/// writes it and whether it changes the binding of the service.
#[derive(Debug)]
pub(crate) struct RegistrationWrite {
    /// The registration change that the composition substitutes.
    pub(crate) change: RegistrationChange,
    /// The statement that writes the registration change.
    pub(crate) statement: FederationStatement,
    /// Whether the binding of the service changes: a new or another binding, an unbinding or the
    /// removal of a bound registration. The manifest of the active supergraph carries the
    /// bindings (Story 8.4), so such a change takes the next policy version.
    pub(crate) rebinds: bool,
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
    write: RegistrationWrite,
    audit: SecurityAuditEvent,
    at: SystemTime,
) -> Result<(), IamError> {
    let locked = ports.policy_epochs.current().await?.version();
    let supergraph = ports
        .supergraph
        .registration_statement(&write.change, at)
        .await?;
    let statement = (write.statement, write.rebinds);
    let change = registration_change(change_id, statement, audit, supergraph, locked)?;
    ports
        .unit_of_work
        .commit(change, WriteMode::Published)
        .await?;
    Ok(())
}

/// The change that writes `statement`: with a composed supergraph it affects decisions, is guarded
/// by the policy version `locked` and activates the supergraph; without one it affects decisions
/// only when it changes a binding (`rebinds`), which the manifest of the active supergraph carries.
/// A registration bound to an upstream is first guarded by [`binding_precondition`].
fn registration_change(
    change_id: ChangeId,
    (statement, rebinds): (FederationStatement, bool),
    audit: SecurityAuditEvent,
    supergraph: Option<ChangeStatement>,
    locked: PolicyVersion,
) -> Result<IamChange, IamError> {
    let guard = binding_precondition(&statement);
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
        None if rebinds => (DecisionEffect::Affected, vec![write]),
        None => (DecisionEffect::Unaffected, vec![write]),
    };
    let statements = guard.into_iter().chain(statements).collect();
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

/// The condition that the unit of work checks again under the lock of the policy epoch for a
/// registration bound to an upstream: the upstream is still stored, not deleted and serves the
/// registered service, so a concurrent deletion refuses the change as a conflict instead of
/// committing a binding to a deleted upstream. A binding names no rate policy.
fn binding_precondition(statement: &FederationStatement) -> Option<ChangeStatement> {
    let FederationStatement::SaveSubgraph(registration) = statement else {
        return None;
    };
    let parts = registration.parts();
    parts.binding.as_ref().map(|binding| {
        GatewayPrecondition::RouteTargets {
            upstream_id: binding.upstream_id,
            service: parts.service.clone(),
            rate_policies: Vec::new(),
        }
        .into()
    })
}

#[async_trait::async_trait]
impl CommandHandler<RegisterSubgraphCommand> for RegisterSubgraphCommandHandler {
    async fn handle(&self, command: RegisterSubgraphCommand) -> Result<(), IamError> {
        self.register(command).await
    }
}

#[cfg(test)]
mod tests;
