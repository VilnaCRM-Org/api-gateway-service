use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, DocumentHash, FederationStatement,
    IamUnitOfWork, TrustedDocumentRepository,
};
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::trusted_document::{FakeTrustedDocumentRepository, trusted_document};
use test_support::unit_of_work::FakeIamUnitOfWork;

use super::{RemoveTrustedDocumentCommand, RemoveTrustedDocumentCommandHandler};
use crate::error::IamError;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(600_000))
        .unwrap()
}

fn actor() -> ActorRef {
    ActorRef::User(Uuid::parse(USER).unwrap())
}

fn hash(fill: char) -> DocumentHash {
    DocumentHash::new(&fill.to_string().repeat(64)).unwrap()
}

fn command(fill: char) -> RemoveTrustedDocumentCommand {
    RemoveTrustedDocumentCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        actor: actor(),
        hash: hash(fill),
    }
}

fn handler(
    repository: FakeTrustedDocumentRepository,
    unit_of_work: &Arc<FakeIamUnitOfWork>,
) -> RemoveTrustedDocumentCommandHandler {
    let documents: Arc<dyn TrustedDocumentRepository> = Arc::new(repository);
    let unit_of_work: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(unit_of_work);
    RemoveTrustedDocumentCommandHandler::new(
        documents,
        unit_of_work,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    )
}

fn stored() -> FakeTrustedDocumentRepository {
    FakeTrustedDocumentRepository::holding(vec![trusted_document('a', "web-app", "{ a }")])
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(
        RemoveTrustedDocumentCommand::NAME,
        "RemoveTrustedDocumentCommand"
    );
}

#[tokio::test]
async fn a_stored_document_commits_its_deletion_and_an_audit_record_that_names_the_hash() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    handler(stored(), &unit_of_work)
        .handle(command('a'))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let [change] = committed.as_slice() else {
        panic!("one change: {committed:?}");
    };
    let parts = change.parts();
    assert_eq!(parts.effect, DecisionEffect::Unaffected);
    assert_eq!(
        parts.statements,
        vec![ChangeStatement::SaveFederation(Box::new(
            FederationStatement::RemoveTrustedDocument(hash('a'))
        ))]
    );
    let audit = parts.audit.parts();
    assert_eq!(audit.action.as_str(), "trusted_document.remove");
    assert_eq!(audit.target.target_type(), "trusted_document");
    assert_eq!(audit.target.target_id(), hash('a').as_str());
    assert_eq!(audit.actor, actor());
    assert_eq!(audit.occurred_at, at());
    assert_eq!(
        audit
            .before
            .as_ref()
            .map(|before| before.as_str().to_owned()),
        Some("clientName=web-app".to_owned())
    );
}

#[tokio::test]
async fn an_unknown_hash_is_not_found_and_commits_nothing() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let outcome = handler(stored(), &unit_of_work).handle(command('b')).await;

    assert!(matches!(outcome, Err(IamError::NotFound)));
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_storage_failure_is_a_storage_error() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let read = handler(FakeTrustedDocumentRepository::failing(), &unit_of_work)
        .handle(command('a'))
        .await;
    let write = handler(stored(), &Arc::new(FakeIamUnitOfWork::failing()))
        .handle(command('a'))
        .await;

    assert!(matches!(read, Err(IamError::Storage(_))));
    assert!(matches!(write, Err(IamError::Storage(_))));
}
