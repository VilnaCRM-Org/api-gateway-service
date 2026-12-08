//! The wiring of the trusted documents (ADR 0034, Epic 7): their command handlers over the guarded
//! unit of work, and their query handlers.

use std::sync::Arc;

use iam_application::graphql::AsyncGraphQlDocumentAnalyzer;
use iam_application::{
    GetTrustedDocumentQueryHandler, ListTrustedDocumentsQueryHandler,
    RegisterTrustedDocumentCommandHandler, RemoveTrustedDocumentCommandHandler,
    TrustedDocumentChecks,
};
use iam_domain::IamUnitOfWork;
use iam_infrastructure::Sha256ContentHasher;
use shared_infrastructure::bus::{InMemoryCommandBus, InMemoryQueryBus};

use super::{Adapters, BootstrapError};

/// Registers the command handlers of the trusted documents.
///
/// # Errors
///
/// [`BootstrapError::DuplicateHandler`] when a command has a handler already.
pub(super) fn register_commands(
    bus: InMemoryCommandBus,
    adapters: &Adapters,
    unit_of_work: &Arc<dyn IamUnitOfWork>,
) -> Result<InMemoryCommandBus, BootstrapError> {
    let register = RegisterTrustedDocumentCommandHandler::new(
        Arc::clone(&adapters.trusted_documents),
        Arc::clone(unit_of_work),
        TrustedDocumentChecks {
            hasher: Arc::new(Sha256ContentHasher),
            analyzer: Arc::new(AsyncGraphQlDocumentAnalyzer),
            policy_epochs: Arc::clone(&adapters.policy_epochs),
        },
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let remove = RemoveTrustedDocumentCommandHandler::new(
        Arc::clone(&adapters.trusted_documents),
        Arc::clone(unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    Ok(bus.register(register)?.register(remove)?)
}

/// Registers the query handlers of the trusted documents.
///
/// # Errors
///
/// [`BootstrapError::DuplicateHandler`] when a query has a handler already.
pub(super) fn register_queries(
    bus: InMemoryQueryBus,
    adapters: &Adapters,
) -> Result<InMemoryQueryBus, BootstrapError> {
    let get = GetTrustedDocumentQueryHandler::new(Arc::clone(&adapters.trusted_documents));
    let list = ListTrustedDocumentsQueryHandler::new(Arc::clone(&adapters.trusted_documents));
    Ok(bus.register(get)?.register(list)?)
}
