use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, FederationStatement, GraphQlSpecStatement,
    IamChange, IamUnitOfWork, PolicyEpochRepository, PolicyVersion, ServiceName, SpecStatus,
    SubgraphRegistration,
};
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::federation::FakeSubgraphRegistrationRepository;
use test_support::graphql_spec::FakeGraphQlSpecRepository;
use test_support::id::SequenceUuidGenerator;
use test_support::policy_epoch::FakePolicyEpochRepository;
use test_support::unit_of_work::FakeIamUnitOfWork;

use super::{RegisterSubgraphCommand, RegisterSubgraphCommandHandler, SubgraphChangePorts};
use crate::error::IamError;
use crate::supergraph_fixtures::{
    IAM_SDL, STUB_KEY_MISMATCH_SDL, STUB_SDL, activated_by, composition, registration,
    registrations, routing_url, version,
};

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";
const MOVED: &str = "https://stub.example.com/graphql";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(600_000))
        .unwrap()
}

fn stub() -> ServiceName {
    ServiceName::new("stub").unwrap()
}

fn command(routing_url: &str) -> RegisterSubgraphCommand {
    RegisterSubgraphCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        actor: ActorRef::User(Uuid::parse(USER).unwrap()),
        service: stub(),
        routing_url: routing_url.to_owned(),
    }
}

fn specs(versions: &[GraphQlSpecStatement]) -> Arc<FakeGraphQlSpecRepository> {
    let repository = FakeGraphQlSpecRepository::new();
    for statement in versions {
        repository.save(statement).unwrap();
    }
    Arc::new(repository)
}

/// What a handler runs against.
struct Setup {
    registered: Arc<FakeSubgraphRegistrationRepository>,
    versions: Vec<GraphQlSpecStatement>,
    epochs: FakePolicyEpochRepository,
    unit_of_work: Arc<FakeIamUnitOfWork>,
}

impl Setup {
    fn new(registered: &[&str], versions: Vec<GraphQlSpecStatement>) -> Self {
        Self {
            registered: registrations(registered),
            versions,
            epochs: FakePolicyEpochRepository::new(),
            unit_of_work: Arc::new(FakeIamUnitOfWork::new()),
        }
    }

    fn handler(self) -> (RegisterSubgraphCommandHandler, Arc<FakeIamUnitOfWork>) {
        let unit_of_work: Arc<dyn IamUnitOfWork> =
            Arc::<FakeIamUnitOfWork>::clone(&self.unit_of_work);
        let policy_epochs: Arc<dyn PolicyEpochRepository> = Arc::new(self.epochs);
        let ports = SubgraphChangePorts {
            registrations: Arc::<FakeSubgraphRegistrationRepository>::clone(&self.registered),
            unit_of_work,
            supergraph: composition(specs(&self.versions), Arc::clone(&self.registered)),
            policy_epochs,
        };
        let handler = RegisterSubgraphCommandHandler::new(
            ports,
            Arc::new(FixedClock::at(at())),
            Arc::new(SequenceUuidGenerator::starting_at(1)),
        );
        (handler, self.unit_of_work)
    }
}

fn active_stub() -> Vec<GraphQlSpecStatement> {
    vec![
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
    ]
}

fn only_change(unit_of_work: &FakeIamUnitOfWork) -> IamChange {
    let committed = unit_of_work.committed();
    let [change] = committed.as_slice() else {
        panic!("one change: {committed:?}");
    };
    change.clone()
}

fn saved(change: &IamChange) -> SubgraphRegistration {
    let saved = change.parts().statements.iter().find_map(|statement| {
        if let ChangeStatement::SaveFederation(federation) = statement
            && let FederationStatement::SaveSubgraph(registration) = federation.as_ref()
        {
            Some(registration.clone())
        } else {
            None
        }
    });
    saved.expect("a saved registration")
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(RegisterSubgraphCommand::NAME, "RegisterSubgraphCommand");
}

#[tokio::test]
async fn a_service_without_an_active_version_is_registered_without_a_composition() {
    let (handler, unit_of_work) = Setup::new(&["iam"], Vec::new()).handler();

    handler.handle(command(&routing_url("stub"))).await.unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Unaffected);
    assert_eq!(change.parts().statements.len(), 1);
    let registration = saved(&change);
    assert_eq!(registration.parts().service, stub());
    assert_eq!(
        registration.parts().routing_url.as_str(),
        routing_url("stub")
    );
    assert_eq!(
        (
            registration.parts().created_at,
            registration.parts().updated_at
        ),
        (at(), at())
    );
    let audit = change.parts().audit.parts();
    assert_eq!(audit.action.as_str(), "subgraph.register");
    assert_eq!(audit.target.target_type(), "subgraph");
    assert_eq!(audit.target.target_id(), "stub");
    assert_eq!(audit.before, None);
    assert_eq!(
        audit
            .after
            .as_ref()
            .map(|summary| summary.as_str().to_owned()),
        Some(format!("routingUrl={}", routing_url("stub")))
    );
    assert_eq!(audit.actor, ActorRef::User(Uuid::parse(USER).unwrap()));
    assert_eq!(audit.occurred_at, at());
}

#[tokio::test]
async fn a_service_with_an_active_version_composes_the_supergraph_in_the_same_change() {
    let (handler, unit_of_work) = Setup::new(&["iam"], active_stub()).handler();

    handler.handle(command(&routing_url("stub"))).await.unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(
        change.parts().statements.first(),
        Some(&ChangeStatement::ExpectPolicyVersion(PolicyVersion::ZERO))
    );
    let supergraph = activated_by(&change).unwrap();
    assert_eq!(supergraph.created_at, at());
    assert!(supergraph.sdl.contains("STUB @join__graph"));
    assert!(supergraph.sdl.contains("IAM @join__graph"));
}

#[tokio::test]
async fn a_new_routing_url_replaces_the_stored_one_and_keeps_the_time_of_registration() {
    let (handler, unit_of_work) = Setup::new(&["iam", "stub"], active_stub()).handler();

    handler.handle(command(MOVED)).await.unwrap();

    let change = only_change(&unit_of_work);
    let moved = saved(&change);
    assert_eq!(moved.parts().routing_url.as_str(), MOVED);
    assert_eq!(
        moved.parts().created_at,
        registration("stub").parts().created_at
    );
    assert_eq!(moved.parts().updated_at, at());
    assert!(activated_by(&change).unwrap().sdl.contains(MOVED));
    assert_eq!(
        change
            .parts()
            .audit
            .parts()
            .before
            .as_ref()
            .map(|summary| summary.as_str().to_owned()),
        Some(format!("routingUrl={}", routing_url("stub")))
    );
}

#[tokio::test]
async fn the_same_routing_url_changes_nothing() {
    let (handler, unit_of_work) = Setup::new(&["stub"], active_stub()).handler();

    handler.handle(command(&routing_url("stub"))).await.unwrap();

    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn an_invalid_routing_url_is_a_violation_of_routing_url_and_commits_nothing() {
    let (handler, unit_of_work) = Setup::new(&[], Vec::new()).handler();

    let error = handler
        .handle(command("ftp://stub/graphql"))
        .await
        .unwrap_err();

    let IamError::Invalid(violations) = error else {
        panic!("a violation expected: {error:?}");
    };
    assert_eq!(violations[0].property_path, "routingUrl");
    assert_eq!(violations[0].code, "format");
    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn a_registration_that_does_not_compose_is_refused_and_commits_nothing() {
    let versions = vec![
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_KEY_MISMATCH_SDL),
    ];
    let (handler, unit_of_work) = Setup::new(&["iam"], versions).handler();

    let error = handler
        .handle(command(&routing_url("stub")))
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::CompositionFailed(_)), "{error:?}");
    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn failing_ports_are_storage_failures() {
    let failing_epochs = Setup {
        epochs: FakePolicyEpochRepository::failing(),
        ..Setup::new(&[], Vec::new())
    };
    let failing_registrations = Setup {
        registered: Arc::new(FakeSubgraphRegistrationRepository::failing()),
        ..Setup::new(&[], Vec::new())
    };
    let failing_commit = Setup {
        unit_of_work: Arc::new(FakeIamUnitOfWork::failing()),
        ..Setup::new(&[], Vec::new())
    };

    for setup in [failing_epochs, failing_registrations, failing_commit] {
        let (handler, _unit_of_work) = setup.handler();
        let error = handler
            .handle(command(&routing_url("stub")))
            .await
            .unwrap_err();
        assert!(matches!(error, IamError::Storage(_)), "{error:?}");
    }
}
