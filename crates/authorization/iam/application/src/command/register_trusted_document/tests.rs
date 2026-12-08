use std::fmt::Write as _;
use std::ops::Add as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, ContentHasher as _, DecisionEffect, DocumentHash,
    FederationStatement, IamUnitOfWork, PolicyEpochRepository, PolicyVersion,
    TrustedDocumentRepository, WriteMode,
};
use rstest::rstest;
use shared_application::http::Violation;
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::federation::LengthHasher;
use test_support::id::SequenceUuidGenerator;
use test_support::policy_epoch::FakePolicyEpochRepository;
use test_support::trusted_document::{FakeTrustedDocumentRepository, trusted_document};
use test_support::unit_of_work::FakeIamUnitOfWork;

use super::{
    MAX_TRUSTED_DOCUMENTS, RegisterTrustedDocumentCommand, RegisterTrustedDocumentCommandHandler,
    TrustedDocumentChecks,
};
use crate::concurrency_fixtures::LiveEpochs;
use crate::error::IamError;
use crate::graphql::AsyncGraphQlDocumentAnalyzer;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";
const QUERY: &str = "query Me { me { id } }";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(600_000))
        .unwrap()
}

fn actor() -> ActorRef {
    ActorRef::User(Uuid::parse(USER).unwrap())
}

fn hash_of(document: &str) -> String {
    DocumentHash::from(LengthHasher.hash(document.as_bytes())).to_string()
}

fn command(hash: &str, client_name: &str, document: &str) -> RegisterTrustedDocumentCommand {
    RegisterTrustedDocumentCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        actor: actor(),
        hash: hash.to_owned(),
        client_name: client_name.to_owned(),
        document: document.to_owned(),
    }
}

fn valid() -> RegisterTrustedDocumentCommand {
    command(&hash_of(QUERY), "web-app", QUERY)
}

fn handler(
    repository: FakeTrustedDocumentRepository,
    unit_of_work: &Arc<FakeIamUnitOfWork>,
) -> RegisterTrustedDocumentCommandHandler {
    let epochs = LiveEpochs::following(unit_of_work);
    handler_reading(repository, unit_of_work, Arc::new(epochs))
}

/// [`handler`] that reads the policy epoch from `policy_epochs`.
fn handler_reading(
    repository: FakeTrustedDocumentRepository,
    unit_of_work: &Arc<FakeIamUnitOfWork>,
    policy_epochs: Arc<dyn PolicyEpochRepository>,
) -> RegisterTrustedDocumentCommandHandler {
    let documents: Arc<dyn TrustedDocumentRepository> = Arc::new(repository);
    let unit_of_work: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(unit_of_work);
    RegisterTrustedDocumentCommandHandler::new(
        documents,
        unit_of_work,
        TrustedDocumentChecks {
            hasher: Arc::new(LengthHasher),
            analyzer: Arc::new(AsyncGraphQlDocumentAnalyzer),
            policy_epochs,
        },
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    )
}

async fn violations_of(command: RegisterTrustedDocumentCommand) -> Vec<Violation> {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let outcome = handler(FakeTrustedDocumentRepository::new(), &unit_of_work)
        .handle(command)
        .await;
    assert_eq!(unit_of_work.committed().len(), 0);
    match outcome {
        Err(IamError::Invalid(violations)) => violations,
        other => panic!("expected a violation, got {other:?}"),
    }
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(
        RegisterTrustedDocumentCommand::NAME,
        "RegisterTrustedDocumentCommand"
    );
}

#[tokio::test]
async fn a_new_document_commits_its_insert_and_an_audit_record_that_names_the_hash() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    handler(FakeTrustedDocumentRepository::new(), &unit_of_work)
        .handle(valid())
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let [change] = committed.as_slice() else {
        panic!("one change: {committed:?}");
    };
    let parts = change.parts();
    assert_eq!(parts.change_id, ChangeId::parse(CHANGE).unwrap());
    assert_eq!(parts.effect, DecisionEffect::Affected);
    assert_eq!(parts.events.len(), 0);
    let [
        ChangeStatement::ExpectPolicyVersion(PolicyVersion::ZERO),
        ChangeStatement::SaveFederation(statement),
    ] = parts.statements.as_slice()
    else {
        panic!("a guarded federation statement: {:?}", parts.statements);
    };
    let FederationStatement::SaveTrustedDocument(document) = statement.as_ref() else {
        panic!("a trusted document: {statement:?}");
    };
    assert_eq!(document.parts().hash.as_str(), hash_of(QUERY));
    assert_eq!(document.parts().client_name.as_str(), "web-app");
    assert_eq!(document.parts().document, QUERY);
    assert_eq!(document.parts().created_by, actor());
    assert_eq!(document.parts().created_at, at());
    let audit = parts.audit.parts();
    assert_eq!(audit.action.as_str(), "trusted_document.register");
    assert_eq!(audit.target.target_type(), "trusted_document");
    assert_eq!(audit.target.target_id(), hash_of(QUERY));
    assert_eq!(audit.actor, actor());
    assert_eq!(audit.occurred_at, at());
    assert_eq!(
        audit.after.as_ref().map(|after| after.as_str().to_owned()),
        Some("clientName=web-app".to_owned())
    );
    assert_eq!(unit_of_work.modes(), vec![WriteMode::Published]);
}

#[tokio::test]
async fn a_registered_hash_changes_nothing() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let mut stored = trusted_document('a', "web-app", QUERY);
    let parts = stored.parts().clone();
    stored = iam_domain::TrustedDocument::restore(iam_domain::TrustedDocumentParts {
        hash: DocumentHash::new(&hash_of(QUERY)).unwrap(),
        ..parts
    });

    handler(
        FakeTrustedDocumentRepository::holding(vec![stored]),
        &unit_of_work,
    )
    .handle(valid())
    .await
    .unwrap();

    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_new_document_beyond_the_limit_is_refused() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let outcome = handler(
        FakeTrustedDocumentRepository::new().counting(MAX_TRUSTED_DOCUMENTS),
        &unit_of_work,
    )
    .handle(valid())
    .await;

    assert!(matches!(outcome, Err(IamError::TrustedDocumentLimit)));
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn the_last_document_below_the_limit_is_registered() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    handler(
        FakeTrustedDocumentRepository::new().counting(MAX_TRUSTED_DOCUMENTS - 1),
        &unit_of_work,
    )
    .handle(valid())
    .await
    .unwrap();

    assert_eq!(unit_of_work.committed().len(), 1);
}

#[rstest]
#[case::hash_format(command("ABC", "web-app", QUERY), "hash", "format")]
#[case::hash_mismatch(command(&"0".repeat(64), "web-app", QUERY), "hash", "hash_mismatch")]
#[case::client_name_length(command(&hash_of(QUERY), "", QUERY), "clientName", "length")]
#[case::client_name_pattern(command(&hash_of(QUERY), "Web", QUERY), "clientName", "format")]
#[tokio::test]
async fn a_value_that_breaks_its_rule_is_a_violation_of_its_property(
    #[case] command: RegisterTrustedDocumentCommand,
    #[case] property: &str,
    #[case] code: &str,
) {
    let violations = violations_of(command).await;

    let [violation] = violations.as_slice() else {
        panic!("one violation: {violations:?}");
    };
    assert_eq!(violation.property_path, property);
    assert_eq!(violation.code, code);
}

#[rstest]
#[case::not_graphql("not a document", "not_executable")]
#[case::a_type_definition("type Query { me: String }", "not_executable")]
#[case::too_deep(&format!("{}{}", "{ a ".repeat(16), "}".repeat(16)), "limits_exceeded")]
#[case::too_many_coordinates(
    &(0..=500).fold(String::from("{"), |mut text, field| {
        write!(text, " f{field}").unwrap();
        text
    }).add(" }"),
    "limits_exceeded"
)]
#[case::above_64_kib(&format!("{QUERY}{}", " ".repeat(65_536)), "length")]
#[tokio::test]
async fn a_document_that_is_not_executable_within_the_limits_is_a_violation_of_document(
    #[case] document: &str,
    #[case] code: &str,
) {
    let violations = violations_of(command(&hash_of(document), "web-app", document)).await;

    let [violation] = violations.as_slice() else {
        panic!("one violation: {violations:?}");
    };
    assert_eq!(violation.property_path, "document");
    assert_eq!(violation.code, code);
}

#[tokio::test]
async fn a_storage_failure_is_a_storage_error() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let outcome = handler(FakeTrustedDocumentRepository::failing(), &unit_of_work)
        .handle(valid())
        .await;

    assert!(matches!(outcome, Err(IamError::Storage(_))));
}

#[tokio::test]
async fn a_registration_that_commits_after_the_count_refuses_the_last_document_below_the_limit() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let racing = Arc::new(LiveEpochs::racing(&unit_of_work));

    let outcome = handler_reading(
        FakeTrustedDocumentRepository::new().counting(MAX_TRUSTED_DOCUMENTS - 1),
        &unit_of_work,
        racing,
    )
    .handle(valid())
    .await;

    assert!(matches!(outcome, Err(IamError::Conflict)), "{outcome:?}");
    let committed = unit_of_work.committed();
    assert_eq!(
        committed.len(),
        1,
        "only the concurrent change: {committed:?}"
    );
    assert_ne!(
        committed[0].parts().change_id,
        ChangeId::parse(CHANGE).unwrap()
    );
}

#[tokio::test]
async fn a_failing_policy_epoch_read_is_a_storage_error() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let outcome = handler_reading(
        FakeTrustedDocumentRepository::new(),
        &unit_of_work,
        Arc::new(FakePolicyEpochRepository::failing()),
    )
    .handle(valid())
    .await;

    assert!(matches!(outcome, Err(IamError::Storage(_))), "{outcome:?}");
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_failing_unit_of_work_is_a_storage_error() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::failing());

    let outcome = handler(FakeTrustedDocumentRepository::new(), &unit_of_work)
        .handle(valid())
        .await;

    assert!(matches!(outcome, Err(IamError::Storage(_))));
}
