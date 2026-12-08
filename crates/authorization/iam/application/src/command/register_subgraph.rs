//! Registers a service as a Federation v2 subgraph with its routing URL and, optionally, the gateway
//! upstream that serves it (ADR 0034, FR-7, FR-8, FR-26).

use std::sync::Arc;
use std::time::SystemTime;

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, EntityVersion, FederationStatement,
    GatewayPrecondition, GuardCheck, IamChange, IamChangeParts, IamUnitOfWork, InvalidRoutingUrl,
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
/// the service in one transaction, which takes the next policy version and is guarded by the policy
/// version read before the registrations and the active versions (FR-8): a concurrent activation
/// or registration that commits after that read refuses the change as a conflict, so no
/// registration is left out of the supergraph. A registration that sets or changes the routing URL
/// asks the unit of work for `iam:upstream:credentials` (NFR-7), because the federation router
/// forwards the caller's credentials to every subgraph.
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
        let locked = self.ports.policy_epochs.current().await?.version();
        let stored = self.ports.registrations.find(&command.service).await?;
        if stored
            .as_ref()
            .is_some_and(|stored| unchanged(stored.parts(), &routing_url, binding.as_ref()))
        {
            return Ok(());
        }
        let now = self.clock.now();
        let before = stored.as_ref().map(routing_summary);
        let sets_routing_url = stored
            .as_ref()
            .is_none_or(|stored| stored.parts().routing_url != routing_url);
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
            locked,
            sets_routing_url,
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
/// writes it, the policy version that guards it and whether it points the router at a new URL.
#[derive(Debug)]
pub(crate) struct RegistrationWrite {
    /// The registration change that the composition substitutes.
    pub(crate) change: RegistrationChange,
    /// The statement that writes the registration change.
    pub(crate) statement: FederationStatement,
    /// The policy version read before the registrations and the active versions that the change
    /// was decided on (FR-8). Every activation, retirement, registration and removal takes the
    /// next policy version, so one that commits after the read refuses the change as a conflict.
    pub(crate) locked: PolicyVersion,
    /// Whether the change sets the routing URL of a new registration or changes the stored one:
    /// the federation router forwards the caller's credentials to the routing URL of every
    /// subgraph, so such a change needs `iam:upstream:credentials`, as an upstream that forwards
    /// them to a new destination does (NFR-7).
    pub(crate) sets_routing_url: bool,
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
    let supergraph = ports
        .supergraph
        .registration_statement(&write.change, at)
        .await?;
    let change = registration_change(change_id, write.statement, audit, supergraph, write.locked)?;
    let change = if write.sets_routing_url {
        change.with_guard(credentials_check())
    } else {
        change
    };
    ports
        .unit_of_work
        .commit(change, WriteMode::Published)
        .await?;
    Ok(())
}

/// The change that writes `statement` and activates the composed supergraph, if any. It affects
/// decisions and is guarded by the policy version `locked`, whether or not it composes: a
/// registration of a service without an active version that committed without the guard would be
/// missing from the supergraph of a concurrent first activation of the service. The manifest of
/// the active supergraph carries the bindings, so the change also writes it. A registration bound
/// to an upstream is first guarded by [`binding_precondition`].
fn registration_change(
    change_id: ChangeId,
    statement: FederationStatement,
    audit: SecurityAuditEvent,
    supergraph: Option<ChangeStatement>,
    locked: PolicyVersion,
) -> Result<IamChange, IamError> {
    let statements = binding_precondition(&statement)
        .into_iter()
        .chain([
            ChangeStatement::ExpectPolicyVersion(locked),
            ChangeStatement::SaveFederation(Box::new(statement)),
        ])
        .chain(supergraph)
        .collect();
    Ok(IamChange::new(IamChangeParts {
        change_id,
        effect: DecisionEffect::Affected,
        statements,
        events: Vec::new(),
        audit,
        entity_version: EntityVersion::INITIAL,
        idempotency: None,
    })?)
}

/// The check that a change of the routing URL asks the unit of work for: `ForwardCredentialsGuard`
/// (`iam:upstream:credentials`) and no route key, since the routing URL receives the caller's
/// credentials as an upstream that forwards them does, while the registration names no route.
const fn credentials_check() -> GuardCheck {
    GuardCheck::Upstream {
        services: Vec::new(),
        credentials_key: true,
    }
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
