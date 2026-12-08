use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, FederationStatement, GraphQlSpecStatement,
    IamChange, IamUnitOfWork, PolicyEpochRepository, PolicyVersion, ServiceName, SpecStatus,
};
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::federation::FakeSubgraphRegistrationRepository;
use test_support::graphql_spec::FakeGraphQlSpecRepository;
use test_support::id::SequenceUuidGenerator;
use test_support::policy_epoch::FakePolicyEpochRepository;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::upstream::FakeUpstreamRepository;

use super::{RemoveSubgraphCommand, RemoveSubgraphCommandHandler};
use crate::command::register_subgraph::SubgraphChangePorts;
use crate::concurrency_fixtures::{LiveEpochs, RacingRegistrations};
use crate::error::IamError;
use crate::supergraph_fixtures::{
    IAM_SDL, STUB_SDL, activated_by, composition, registrations, routing_url, version,
};

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(600_000))
        .unwrap()
}

fn stub() -> ServiceName {
    ServiceName::new("stub").unwrap()
}

fn command() -> RemoveSubgraphCommand {
    RemoveSubgraphCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        actor: ActorRef::User(Uuid::parse(USER).unwrap()),
        service: stub(),
    }
}

fn handler(
    registered: Arc<FakeSubgraphRegistrationRepository>,
    versions: &[GraphQlSpecStatement],
    unit_of_work: &Arc<FakeIamUnitOfWork>,
) -> RemoveSubgraphCommandHandler {
    let ports = ports(registered, versions, unit_of_work);
    handler_over(ports)
}

/// The ports over the registrations, the versions and the unit of work, at the seeded policy
/// version.
fn ports(
    registered: Arc<FakeSubgraphRegistrationRepository>,
    versions: &[GraphQlSpecStatement],
    unit_of_work: &Arc<FakeIamUnitOfWork>,
) -> SubgraphChangePorts {
    let specs = FakeGraphQlSpecRepository::new();
    for statement in versions {
        specs.save(statement).unwrap();
    }
    let unit_of_work: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(unit_of_work);
    let policy_epochs: Arc<dyn PolicyEpochRepository> = Arc::new(FakePolicyEpochRepository::new());
    SubgraphChangePorts {
        registrations: Arc::<FakeSubgraphRegistrationRepository>::clone(&registered),
        unit_of_work,
        supergraph: composition(Arc::new(specs), registered),
        policy_epochs,
        upstreams: Arc::new(FakeUpstreamRepository::new()),
    }
}

fn handler_over(ports: SubgraphChangePorts) -> RemoveSubgraphCommandHandler {
    RemoveSubgraphCommandHandler::new(
        ports,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    )
}

fn only_change(unit_of_work: &FakeIamUnitOfWork) -> IamChange {
    let committed = unit_of_work.committed();
    let [change] = committed.as_slice() else {
        panic!("one change: {committed:?}");
    };
    change.clone()
}

fn removal() -> ChangeStatement {
    ChangeStatement::SaveFederation(Box::new(FederationStatement::RemoveSubgraph(stub())))
}

/// The statements of a removal without a composition, read at the seeded policy version.
fn guarded_removal() -> Vec<ChangeStatement> {
    vec![
        ChangeStatement::ExpectPolicyVersion(PolicyVersion::ZERO),
        removal(),
    ]
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(RemoveSubgraphCommand::NAME, "RemoveSubgraphCommand");
}

#[tokio::test]
async fn a_registration_without_an_active_version_is_removed_under_the_policy_version_it_read() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    handler(registrations(&["iam", "stub"]), &[], &unit_of_work)
        .handle(command())
        .await
        .unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(change.parts().statements, guarded_removal());
    let audit = change.parts().audit.parts();
    assert_eq!(audit.action.as_str(), "subgraph.remove");
    assert_eq!(audit.target.target_type(), "subgraph");
    assert_eq!(audit.target.target_id(), "stub");
    assert_eq!(
        audit
            .before
            .as_ref()
            .map(|summary| summary.as_str().to_owned()),
        Some(format!("routingUrl={}", routing_url("stub")))
    );
    assert_eq!(
        audit
            .after
            .as_ref()
            .map(|summary| summary.as_str().to_owned()),
        Some("removed".to_owned())
    );
    assert_eq!(audit.occurred_at, at());
}

#[tokio::test]
async fn a_registration_with_an_active_version_composes_the_supergraph_without_it() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
    ];

    handler(registrations(&["iam", "stub"]), &versions, &unit_of_work)
        .handle(command())
        .await
        .unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert!(change.parts().statements.contains(&removal()));
    let supergraph = activated_by(&change).unwrap();
    assert!(supergraph.sdl.contains("IAM @join__graph"));
    assert!(!supergraph.sdl.contains("STUB @join__graph"));
}

#[tokio::test]
async fn a_service_without_a_registration_is_not_found_and_commits_nothing() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let error = handler(registrations(&["iam"]), &[], &unit_of_work)
        .handle(command())
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::NotFound), "{error:?}");
    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn a_failing_repository_is_a_storage_failure() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());

    let error = handler(
        Arc::new(FakeSubgraphRegistrationRepository::failing()),
        &[],
        &unit_of_work,
    )
    .handle(command())
    .await
    .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)), "{error:?}");
}

#[tokio::test]
async fn removing_a_bound_registration_without_an_active_version_takes_a_policy_version() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let registered = registrations(&["iam"]);
    let binding = iam_domain::SubgraphBinding {
        upstream_id: iam_domain::UpstreamId::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ad").unwrap(),
        path: iam_domain::SubgraphPath::default_path(),
    };
    registered
        .save(crate::supergraph_fixtures::registration("stub").with_binding(Some(binding), at()));

    handler(registered, &[], &unit_of_work)
        .handle(command())
        .await
        .unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(change.parts().statements, guarded_removal());
}

#[tokio::test]
async fn a_change_that_commits_after_the_read_of_the_policy_version_refuses_the_removal() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let registered = registrations(&["iam", "stub"]);
    let ports = SubgraphChangePorts {
        registrations: Arc::new(RacingRegistrations::new(&registered, &unit_of_work)),
        policy_epochs: Arc::new(LiveEpochs::following(&unit_of_work)),
        ..ports(Arc::clone(&registered), &[], &unit_of_work)
    };

    let error = handler_over(ports).handle(command()).await.unwrap_err();

    assert!(matches!(error, IamError::Conflict), "{error:?}");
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
