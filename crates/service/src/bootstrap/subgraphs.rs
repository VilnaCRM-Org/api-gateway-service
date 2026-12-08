//! The wiring of the subgraph registrations (ADR 0034, Story 3.7): their command handlers over the
//! guarded unit of work and the composition of the supergraph, and their query handlers.

use std::sync::Arc;

use iam_application::graphql::AsyncGraphQlSubgraphParser;
use iam_application::{
    ComposeSupergraph, CompositionPorts, GetSubgraphQueryHandler, ListSubgraphsQueryHandler,
    RegisterSubgraphCommandHandler, RemoveSubgraphCommandHandler, SubgraphChangePorts,
};
use iam_domain::IamUnitOfWork;
use iam_infrastructure::Sha256ContentHasher;
use shared_infrastructure::bus::{InMemoryCommandBus, InMemoryQueryBus};

use super::{Adapters, BootstrapError};

/// Registers the command handlers of the subgraph registrations.
///
/// # Errors
///
/// [`BootstrapError::DuplicateHandler`] when a command has a handler already.
pub(super) fn register_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let ports = SubgraphChangePorts {
        registrations: Arc::clone(&adapters.subgraph_registrations),
        unit_of_work: Arc::clone(unit_of_work),
        supergraph: Arc::new(ComposeSupergraph::new(CompositionPorts {
            registrations: Arc::clone(&adapters.subgraph_registrations),
            specs: Arc::clone(&adapters.graphql_specs),
            parser: Arc::new(AsyncGraphQlSubgraphParser),
            hasher: Arc::new(Sha256ContentHasher),
        })),
        policy_epochs: Arc::clone(&adapters.policy_epochs),
        upstreams: Arc::clone(&adapters.upstreams),
    };
    let register = RegisterSubgraphCommandHandler::new(
        ports.clone(),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let remove = RemoveSubgraphCommandHandler::new(
        ports,
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(register)?.register(remove)?)
}

/// Registers the query handlers of the subgraph registrations.
///
/// # Errors
///
/// [`BootstrapError::DuplicateHandler`] when a query has a handler already.
pub(super) fn register_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetSubgraphQueryHandler::new(Arc::clone(&adapters.subgraph_registrations));
    let list = ListSubgraphsQueryHandler::new(Arc::clone(&adapters.subgraph_registrations));
    Ok(bus.register(get)?.register(list)?)
}
