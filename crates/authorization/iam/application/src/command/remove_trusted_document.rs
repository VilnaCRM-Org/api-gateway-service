//! Removes a trusted document (ADR 0034, Epic 7, FR-22).

use std::sync::Arc;

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, DocumentHash, EntityVersion,
    FederationStatement, IamChange, IamChangeParts, IamUnitOfWork, TrustedDocumentRepository,
    WriteMode,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use super::register_trusted_document::AUDIT_KIND;
use crate::error::IamError;

/// The audit action of a removed trusted document.
const REMOVE_ACTION: &str = "trusted_document.remove";

/// Removes the trusted document with the hash, as `actor`.
///
/// The caller chooses the identifier of the change; the command returns no data.
#[derive(Debug, Clone)]
pub struct RemoveTrustedDocumentCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// Who removes the document.
    pub actor: ActorRef,
    /// The hash of the document.
    pub hash: DocumentHash,
}

impl Command for RemoveTrustedDocumentCommand {
    type Error = IamError;
    const NAME: &'static str = "RemoveTrustedDocumentCommand";
}

/// Handles [`RemoveTrustedDocumentCommand`].
///
/// An unknown hash is [`IamError::NotFound`]. Otherwise it commits the deletion and an audit record
/// that names the hash in one transaction, which takes the next policy version and tombstones the
/// `trusted-document/{hash}` state record (Story 7.3); a document removed concurrently is not found
/// either.
#[derive(Debug)]
pub struct RemoveTrustedDocumentCommandHandler {
    documents: Arc<dyn TrustedDocumentRepository>,
    unit_of_work: Arc<dyn IamUnitOfWork>,
    clock: Arc<dyn Clock>,
    uuid_generator: Arc<dyn UuidGenerator>,
}

impl RemoveTrustedDocumentCommandHandler {
    /// A handler over the repository, the unit of work, the clock and the identifier source.
    #[must_use]
    pub const fn new(
        documents: Arc<dyn TrustedDocumentRepository>,
        unit_of_work: Arc<dyn IamUnitOfWork>,
        clock: Arc<dyn Clock>,
        uuid_generator: Arc<dyn UuidGenerator>,
    ) -> Self {
        Self {
            documents,
            unit_of_work,
            clock,
            uuid_generator,
        }
    }

    async fn remove(&self, command: RemoveTrustedDocumentCommand) -> Result<(), IamError> {
        let stored = self
            .documents
            .find(&command.hash)
            .await?
            .ok_or(IamError::NotFound)?;
        let record = ChangeRecord {
            action: REMOVE_ACTION,
            kind: AUDIT_KIND,
            target_id: command.hash.to_string(),
            actor: &command.actor,
            occurred_at: self.clock.now(),
            before: Some(format!("clientName={}", stored.parts().client_name)),
            after: "removed".to_owned(),
            idempotency: None,
        };
        let audit = committed(self.uuid_generator.as_ref(), record)?;
        let change = IamChange::new(IamChangeParts {
            change_id: command.change_id,
            effect: DecisionEffect::Affected,
            statements: vec![ChangeStatement::SaveFederation(Box::new(
                FederationStatement::RemoveTrustedDocument(command.hash),
            ))],
            events: Vec::new(),
            audit,
            entity_version: EntityVersion::INITIAL,
            idempotency: None,
        })?;
        self.unit_of_work
            .commit(change, WriteMode::Published)
            .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl CommandHandler<RemoveTrustedDocumentCommand> for RemoveTrustedDocumentCommandHandler {
    async fn handle(&self, command: RemoveTrustedDocumentCommand) -> Result<(), IamError> {
        self.remove(command).await
    }
}

#[cfg(test)]
mod tests;
