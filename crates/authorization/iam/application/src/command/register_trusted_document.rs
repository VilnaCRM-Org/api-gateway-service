//! Registers a trusted document (ADR 0034, Epic 7, FR-22).

use std::sync::Arc;

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, ContentHasher, DecisionEffect, DocumentLimits,
    DocumentRefusal, EntityVersion, FederationStatement, GraphQlDocumentAnalyzer, IamChange,
    IamChangeParts, IamUnitOfWork, InvalidTrustedDocument, PolicyEpochRepository, PolicyVersion,
    TrustedDocument, TrustedDocumentDraft, TrustedDocumentRepository, WriteMode,
};
use shared_domain::{Clock, Command, CommandHandler, UuidGenerator};

use super::gateway_audit::{ChangeRecord, committed};
use crate::error::IamError;

/// The audit action of a registered trusted document.
pub(crate) const REGISTER_ACTION: &str = "trusted_document.register";

/// The kind of the target of the audit records of the trusted documents.
pub(crate) const AUDIT_KIND: &str = "trusted_document";

/// The most trusted documents that can be registered at once.
pub const MAX_TRUSTED_DOCUMENTS: u64 = 10_000;

/// The property of the request that carries the document.
const DOCUMENT_PROPERTY: &str = "document";

/// Registers the document under its sha256 `hash` for the client `client_name`, as `actor`.
///
/// A hash that is registered already changes nothing. The caller chooses the identifier of the
/// change; the command returns no data.
#[derive(Debug, Clone)]
pub struct RegisterTrustedDocumentCommand {
    /// The identifier of the change, the key of its receipt.
    pub change_id: ChangeId,
    /// Who registers the document.
    pub actor: ActorRef,
    /// The claimed lower-case hexadecimal sha256 of the document.
    pub hash: String,
    /// The client that sends the document.
    pub client_name: String,
    /// The GraphQL document.
    pub document: String,
}

impl Command for RegisterTrustedDocumentCommand {
    type Error = IamError;
    const NAME: &'static str = "RegisterTrustedDocumentCommand";
}

/// The ports that check a trusted document before it is registered.
#[derive(Debug, Clone)]
pub struct TrustedDocumentChecks {
    /// Computes the sha256 of the document.
    pub hasher: Arc<dyn ContentHasher>,
    /// Checks that the document is executable within the decision limits.
    pub analyzer: Arc<dyn GraphQlDocumentAnalyzer>,
    /// The current policy epoch, read before the count so that the cap of
    /// [`MAX_TRUSTED_DOCUMENTS`] holds under the lock of the epoch.
    pub policy_epochs: Arc<dyn PolicyEpochRepository>,
}

/// Handles [`RegisterTrustedDocumentCommand`].
///
/// It refuses a hash, a client name or a document that breaks its rule, a hash that is not the
/// sha256 of the document and a document that is not an executable GraphQL document within the
/// limits of the decision API (64 KiB, depth 15, 500 coordinates), each as a violation of its
/// property. A hash that is registered already returns without a write; a new document beyond
/// [`MAX_TRUSTED_DOCUMENTS`] is [`IamError::TrustedDocumentLimit`]. Otherwise it commits the
/// insert and an audit record that names the hash in one transaction, which takes the next policy
/// version and writes the `trusted-document/{hash}` state record (Story 7.3). The change is guarded
/// by the policy version read before the count (FR-22): every registration and removal of a
/// trusted document takes the next policy version, so one that commits after the count refuses the
/// change as a conflict and concurrent registrations never pass the cap.
#[derive(Debug)]
pub struct RegisterTrustedDocumentCommandHandler {
    documents: Arc<dyn TrustedDocumentRepository>,
    unit_of_work: Arc<dyn IamUnitOfWork>,
    checks: TrustedDocumentChecks,
    clock: Arc<dyn Clock>,
    uuid_generator: Arc<dyn UuidGenerator>,
}

impl RegisterTrustedDocumentCommandHandler {
    /// A handler over the repository, the unit of work, the checks, the clock and the identifier
    /// source.
    #[must_use]
    pub const fn new(
        documents: Arc<dyn TrustedDocumentRepository>,
        unit_of_work: Arc<dyn IamUnitOfWork>,
        checks: TrustedDocumentChecks,
        clock: Arc<dyn Clock>,
        uuid_generator: Arc<dyn UuidGenerator>,
    ) -> Self {
        Self {
            documents,
            unit_of_work,
            checks,
            clock,
            uuid_generator,
        }
    }

    async fn register(&self, command: RegisterTrustedDocumentCommand) -> Result<(), IamError> {
        let document = self.checked(&command)?;
        if self.documents.find(&document.parts().hash).await?.is_some() {
            return Ok(());
        }
        let locked = self.checks.policy_epochs.current().await?.version();
        if self.documents.count().await? >= MAX_TRUSTED_DOCUMENTS {
            return Err(IamError::TrustedDocumentLimit);
        }
        let change = self.change_of(command.change_id, document, locked)?;
        self.unit_of_work
            .commit(change, WriteMode::Published)
            .await?;
        Ok(())
    }

    /// The trusted document of the command, once every rule holds.
    fn checked(
        &self,
        command: &RegisterTrustedDocumentCommand,
    ) -> Result<TrustedDocument, IamError> {
        let draft = TrustedDocumentDraft {
            hash: &command.hash,
            client_name: &command.client_name,
            document: command.document.clone(),
        };
        let document = TrustedDocument::register(
            draft,
            command.actor.clone(),
            self.clock.now(),
            self.checks.hasher.as_ref(),
        )
        .map_err(invalid)?;
        self.checks
            .analyzer
            .check_executable(&document.parts().document, &DocumentLimits::decision_api())
            .map_err(not_executable)?;
        Ok(document)
    }

    /// The change that registers the document while the policy version is still `locked`: the
    /// insert and the audit record.
    fn change_of(
        &self,
        change_id: ChangeId,
        document: TrustedDocument,
        locked: PolicyVersion,
    ) -> Result<IamChange, IamError> {
        let parts = document.parts();
        let record = ChangeRecord {
            action: REGISTER_ACTION,
            kind: AUDIT_KIND,
            target_id: parts.hash.to_string(),
            actor: &parts.created_by,
            occurred_at: parts.created_at,
            before: None,
            after: format!("clientName={}", parts.client_name),
            idempotency: None,
        };
        let audit = committed(self.uuid_generator.as_ref(), record)?;
        Ok(IamChange::new(IamChangeParts {
            change_id,
            effect: DecisionEffect::Affected,
            statements: vec![
                ChangeStatement::ExpectPolicyVersion(locked),
                ChangeStatement::SaveFederation(Box::new(
                    FederationStatement::SaveTrustedDocument(document),
                )),
            ],
            events: Vec::new(),
            audit,
            entity_version: EntityVersion::INITIAL,
            idempotency: None,
        })?)
    }
}

/// The violation of the property that breaks a rule of a trusted document.
pub(crate) fn invalid(error: InvalidTrustedDocument) -> IamError {
    IamError::invalid_property(error.property_path(), &error.to_string(), error.code())
}

/// The violation of a document that is not an executable GraphQL document within the limits.
fn not_executable(refusal: DocumentRefusal) -> IamError {
    let (message, code) = match refusal {
        DocumentRefusal::LimitsExceeded(_) => (
            "This value must keep the limits of the decision API: 65536 bytes, depth 15 and 500 coordinates.",
            "limits_exceeded",
        ),
        DocumentRefusal::MalformedOperation | DocumentRefusal::UnknownOperation => (
            "This value must be an executable GraphQL document.",
            "not_executable",
        ),
    };
    IamError::invalid_property(DOCUMENT_PROPERTY, message, code)
}

#[async_trait::async_trait]
impl CommandHandler<RegisterTrustedDocumentCommand> for RegisterTrustedDocumentCommandHandler {
    async fn handle(&self, command: RegisterTrustedDocumentCommand) -> Result<(), IamError> {
        self.register(command).await
    }
}

#[cfg(test)]
mod tests;
