use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeId, ChangeStatement, DecisionEffect, FederationStatement, GatewayPrecondition,
    GraphQlSpecStatement, GuardCheck, IamChange, IamUnitOfWork, PolicyEpochRepository,
    PolicyVersion, RejectedAttempt, ServiceName, SpecStatus, SubgraphBinding, SubgraphPath,
    SubgraphRegistration, UpstreamId, UpstreamParts,
};
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::federation::{FakeSubgraphRegistrationRepository, LengthHasher};
use test_support::graphql_spec::FakeGraphQlSpecRepository;
use test_support::id::SequenceUuidGenerator;
use test_support::policy_epoch::FakePolicyEpochRepository;
use test_support::role::FakeRoleRepository;
use test_support::seed::TestRng;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::upstream::{FakeUpstreamRepository, upstream};
use test_support::user_role::FakeUserRoleRepository;

use super::{RegisterSubgraphCommand, RegisterSubgraphCommandHandler, SubgraphChangePorts};
use crate::compose_supergraph::{ComposeSupergraph, CompositionPorts};
use crate::concurrency_fixtures::{LiveEpochs, RacingRegistrations};
use crate::error::IamError;
use crate::graphql::AsyncGraphQlSubgraphParser;
use crate::rejected_attempt_fixtures::{FakeRejectedAttemptLog, guarded_reading, policy_holding};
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
        upstream_id: None,
        path: None,
    }
}

/// The stored upstreams of the tests: `stub-upstream`, which serves `stub`, and `billing`, which
/// serves `billing`.
fn stored_upstreams() -> Vec<UpstreamParts> {
    let mut rng = TestRng::from_env();
    vec![
        upstream(&mut rng, "stub-upstream", "stub").parts().clone(),
        upstream(&mut rng, "billing", "billing").parts().clone(),
    ]
}

/// The identifier of the stored upstream named `name`.
fn upstream_named(upstreams: &[UpstreamParts], name: &str) -> UpstreamId {
    upstreams
        .iter()
        .find(|upstream| upstream.name.as_str() == name)
        .unwrap()
        .id
}

fn bound(
    routing_url: &str,
    upstream_id: UpstreamId,
    path: Option<&str>,
) -> RegisterSubgraphCommand {
    RegisterSubgraphCommand {
        upstream_id: Some(upstream_id),
        path: path.map(str::to_owned),
        ..command(routing_url)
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
    upstreams: FakeUpstreamRepository,
}

impl Setup {
    fn new(registered: &[&str], versions: Vec<GraphQlSpecStatement>) -> Self {
        Self {
            registered: registrations(registered),
            versions,
            epochs: FakePolicyEpochRepository::new(),
            unit_of_work: Arc::new(FakeIamUnitOfWork::new()),
            upstreams: FakeUpstreamRepository::new(),
        }
    }

    fn with_upstreams(self, upstreams: Vec<UpstreamParts>) -> Self {
        Self {
            upstreams: FakeUpstreamRepository::holding(upstreams),
            ..self
        }
    }

    fn handler(self) -> (RegisterSubgraphCommandHandler, Arc<FakeIamUnitOfWork>) {
        let unit_of_work = Arc::clone(&self.unit_of_work);
        (handler_over(self.ports()), unit_of_work)
    }

    /// The ports over what the setup holds, committing to its unit of work.
    fn ports(self) -> SubgraphChangePorts {
        let unit_of_work: Arc<dyn IamUnitOfWork> = self.unit_of_work;
        let policy_epochs: Arc<dyn PolicyEpochRepository> = Arc::new(self.epochs);
        SubgraphChangePorts {
            registrations: Arc::<FakeSubgraphRegistrationRepository>::clone(&self.registered),
            unit_of_work,
            supergraph: composition(specs(&self.versions), Arc::clone(&self.registered)),
            policy_epochs,
            upstreams: Arc::new(self.upstreams),
        }
    }

    /// The handler over the setup whose unit of work runs the rights checks for an actor that
    /// holds `grants`, and the buffer that receives its refusals.
    fn guarded(self, grants: &[&str]) -> (RegisterSubgraphCommandHandler, Guarded) {
        let attempts = Arc::new(FakeRejectedAttemptLog::new());
        let inner = Arc::clone(&self.unit_of_work);
        let unit_of_work = guarded_reading(
            Arc::clone(&inner),
            (
                Arc::new(FakeRoleRepository::new()),
                Arc::new(FakeUserRoleRepository::new()),
            ),
            &attempts,
            at(),
            policy_holding(USER, grants),
        );
        let ports = SubgraphChangePorts {
            unit_of_work,
            ..self.ports()
        };
        (handler_over(ports), Guarded { inner, attempts })
    }
}

/// What a guarded unit of work committed and refused.
struct Guarded {
    inner: Arc<FakeIamUnitOfWork>,
    attempts: Arc<FakeRejectedAttemptLog>,
}

fn handler_over(ports: SubgraphChangePorts) -> RegisterSubgraphCommandHandler {
    RegisterSubgraphCommandHandler::new(
        ports,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    )
}

/// The check of a change of the routing URL: `iam:upstream:credentials` and no route key.
fn credentials_check() -> GuardCheck {
    GuardCheck::Upstream {
        services: Vec::new(),
        credentials_key: true,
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
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(change.parts().statements.len(), 2);
    assert_eq!(
        change.parts().statements.first(),
        Some(&ChangeStatement::ExpectPolicyVersion(PolicyVersion::ZERO))
    );
    assert_eq!(change.guard(), Some(&credentials_check()));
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

#[tokio::test]
async fn a_binding_to_an_upstream_of_the_service_is_saved_with_the_default_path_and_guarded() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let (handler, unit_of_work) = Setup::new(&["iam"], Vec::new())
        .with_upstreams(upstreams)
        .handler();

    handler
        .handle(bound(&routing_url("stub"), id, None))
        .await
        .unwrap();

    let change = only_change(&unit_of_work);
    let expected = SubgraphBinding {
        upstream_id: id,
        path: SubgraphPath::default_path(),
    };
    assert_eq!(saved(&change).parts().binding, Some(expected));
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(
        change.parts().statements.first(),
        Some(&ChangeStatement::from(GatewayPrecondition::RouteTargets {
            upstream_id: id,
            service: stub(),
            rate_policies: Vec::new(),
        }))
    );
    assert_eq!(
        change
            .parts()
            .audit
            .parts()
            .after
            .as_ref()
            .map(|summary| summary.as_str().to_owned()),
        Some(format!(
            "routingUrl={} upstreamId={id} path=/graphql",
            routing_url("stub")
        ))
    );
}

#[tokio::test]
async fn a_binding_of_a_composed_subgraph_is_guarded_before_the_policy_version() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let (handler, unit_of_work) = Setup::new(&["iam"], active_stub())
        .with_upstreams(upstreams)
        .handler();

    handler
        .handle(bound(&routing_url("stub"), id, Some("/api/graphql")))
        .await
        .unwrap();

    let change = only_change(&unit_of_work);
    let statements = &change.parts().statements;
    assert!(matches!(
        statements.first(),
        Some(ChangeStatement::ExpectGateway(_))
    ));
    assert_eq!(
        statements.get(1),
        Some(&ChangeStatement::ExpectPolicyVersion(PolicyVersion::ZERO))
    );
    let binding = saved(&change).parts().binding.clone().unwrap();
    assert_eq!(binding.path.as_str(), "/api/graphql");
}

#[tokio::test]
async fn binding_a_stored_registration_replaces_its_binding_and_keeps_its_routing_url() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let (handler, unit_of_work) = Setup::new(&["iam", "stub"], Vec::new())
        .with_upstreams(upstreams)
        .handler();

    handler
        .handle(bound(&routing_url("stub"), id, None))
        .await
        .unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.guard(), None);
    let saved = saved(&change);
    assert_eq!(saved.parts().routing_url.as_str(), routing_url("stub"));
    assert_eq!(
        saved
            .parts()
            .binding
            .as_ref()
            .map(|binding| binding.upstream_id),
        Some(id)
    );
    assert_eq!(saved.parts().updated_at, at());
}

#[tokio::test]
async fn the_same_routing_url_and_binding_change_nothing() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let registered = Arc::new(FakeSubgraphRegistrationRepository::new());
    let binding = SubgraphBinding {
        upstream_id: id,
        path: SubgraphPath::default_path(),
    };
    registered.save(registration("stub").with_binding(Some(binding), at()));
    let (handler, unit_of_work) = Setup {
        registered,
        ..Setup::new(&[], Vec::new()).with_upstreams(upstreams)
    }
    .handler();

    handler
        .handle(bound(&routing_url("stub"), id, Some("/graphql")))
        .await
        .unwrap();

    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn an_unknown_upstream_is_a_violation_of_upstream_id_and_commits_nothing() {
    let missing = UpstreamId::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ff").unwrap();
    let (handler, unit_of_work) = Setup::new(&[], Vec::new())
        .with_upstreams(stored_upstreams())
        .handler();

    let error = handler
        .handle(bound(&routing_url("stub"), missing, None))
        .await
        .unwrap_err();

    let IamError::Invalid(violations) = error else {
        panic!("a violation expected: {error:?}");
    };
    assert_eq!(violations[0].property_path, "upstreamId");
    assert_eq!(violations[0].code, "exists");
    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn an_upstream_of_another_service_is_a_violation_of_upstream_id() {
    let upstreams = stored_upstreams();
    let billing = upstream_named(&upstreams, "billing");
    let (handler, unit_of_work) = Setup::new(&[], Vec::new())
        .with_upstreams(upstreams)
        .handler();

    let error = handler
        .handle(bound(&routing_url("stub"), billing, None))
        .await
        .unwrap_err();

    let IamError::Invalid(violations) = error else {
        panic!("a violation expected: {error:?}");
    };
    assert_eq!(violations[0].property_path, "upstreamId");
    assert_eq!(violations[0].code, "service_mismatch");
    assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn a_path_that_is_not_absolute_or_has_no_upstream_is_a_violation_of_path() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let relative = bound(&routing_url("stub"), id, Some("graphql"));
    let unbound = RegisterSubgraphCommand {
        path: Some("/graphql".to_owned()),
        ..command(&routing_url("stub"))
    };

    for (refused, code) in [(relative, "format"), (unbound, "required")] {
        let (handler, unit_of_work) = Setup::new(&[], Vec::new())
            .with_upstreams(upstreams.clone())
            .handler();
        let error = handler.handle(refused).await.unwrap_err();
        let IamError::Invalid(violations) = error else {
            panic!("a violation expected: {error:?}");
        };
        assert_eq!(violations[0].property_path, "path");
        assert_eq!(violations[0].code, code);
        assert_eq!(unit_of_work.committed(), Vec::<IamChange>::new());
    }
}

#[tokio::test]
async fn a_failing_upstream_read_is_a_storage_failure() {
    let id = upstream_named(&stored_upstreams(), "stub-upstream");
    let (handler, _unit_of_work) = Setup {
        upstreams: FakeUpstreamRepository::failing(),
        ..Setup::new(&[], Vec::new())
    }
    .handler();

    let error = handler
        .handle(bound(&routing_url("stub"), id, None))
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)), "{error:?}");
}

#[tokio::test]
async fn a_new_routing_url_with_the_same_binding_and_no_composition_needs_the_credentials_key() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let registered = Arc::new(FakeSubgraphRegistrationRepository::new());
    let binding = SubgraphBinding {
        upstream_id: id,
        path: SubgraphPath::default_path(),
    };
    registered.save(registration("stub").with_binding(Some(binding), at()));
    let (handler, unit_of_work) = Setup {
        registered,
        ..Setup::new(&[], Vec::new()).with_upstreams(upstreams)
    }
    .handler();

    handler.handle(bound(MOVED, id, None)).await.unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(change.guard(), Some(&credentials_check()));
}

#[tokio::test]
async fn unbinding_a_registration_without_a_composition_takes_a_policy_version() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let registered = Arc::new(FakeSubgraphRegistrationRepository::new());
    let binding = SubgraphBinding {
        upstream_id: id,
        path: SubgraphPath::default_path(),
    };
    registered.save(registration("stub").with_binding(Some(binding), at()));
    let (handler, unit_of_work) = Setup {
        registered,
        ..Setup::new(&[], Vec::new()).with_upstreams(upstreams)
    }
    .handler();

    handler.handle(command(&routing_url("stub"))).await.unwrap();

    let change = only_change(&unit_of_work);
    assert_eq!(change.parts().effect, DecisionEffect::Affected);
    assert_eq!(saved(&change).parts().binding, None);
    assert_eq!(
        change
            .parts()
            .statements
            .iter()
            .flat_map(ChangeStatement::state_keys)
            .collect::<Vec<_>>(),
        [iam_domain::StateKey::SupergraphManifest]
    );
}

#[tokio::test]
async fn a_change_that_commits_after_the_read_of_the_policy_version_refuses_the_registration() {
    // A first activation of `stub` that commits between the reads of the registration, which then
    // compose a supergraph without its new SDL: the registration may not commit after it.
    let setup = Setup::new(&["iam"], active_stub());
    let unit_of_work = Arc::clone(&setup.unit_of_work);
    let registered = Arc::clone(&setup.registered);
    let racing = Arc::new(RacingRegistrations::new(&registered, &unit_of_work));
    let specs = specs(&setup.versions);
    let ports = SubgraphChangePorts {
        registrations: Arc::<RacingRegistrations>::clone(&racing),
        policy_epochs: Arc::new(LiveEpochs::following(&unit_of_work)),
        supergraph: Arc::new(ComposeSupergraph::new(CompositionPorts {
            registrations: racing,
            specs,
            parser: Arc::new(AsyncGraphQlSubgraphParser),
            hasher: Arc::new(LengthHasher),
        })),
        ..setup.ports()
    };

    let error = handler_over(ports)
        .handle(command(&routing_url("stub")))
        .await
        .unwrap_err();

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

#[tokio::test]
async fn a_new_routing_url_by_a_holder_of_the_credentials_key_commits() {
    let (handler, guarded) =
        Setup::new(&["iam", "stub"], Vec::new()).guarded(&["iam:upstream:credentials"]);

    handler.handle(command(MOVED)).await.unwrap();

    let change = only_change(&guarded.inner);
    assert_eq!(saved(&change).parts().routing_url.as_str(), MOVED);
    assert_eq!(guarded.attempts.offered(), Vec::<RejectedAttempt>::new());
}

#[tokio::test]
async fn a_new_or_changed_routing_url_without_the_credentials_key_is_refused_and_audited() {
    for (registered, routing_url) in [
        (&[][..], routing_url("stub")),
        (&["stub"][..], MOVED.to_owned()),
    ] {
        let (handler, guarded) = Setup::new(registered, Vec::new()).guarded(&[]);

        let error = handler.handle(command(&routing_url)).await.unwrap_err();

        assert!(matches!(error, IamError::PermissionDenied), "{error:?}");
        assert_eq!(guarded.inner.committed(), Vec::<IamChange>::new());
        let offered = guarded.attempts.offered();
        assert_eq!(offered.len(), 1, "{offered:?}");
        assert_eq!(offered[0].reason.as_str(), "forward_credentials_forbidden");
        assert_eq!(offered[0].action.as_str(), "subgraph.register");
    }
}

#[tokio::test]
async fn a_new_binding_with_the_same_routing_url_needs_no_credentials_key() {
    let upstreams = stored_upstreams();
    let id = upstream_named(&upstreams, "stub-upstream");
    let (handler, guarded) = Setup::new(&["iam", "stub"], Vec::new())
        .with_upstreams(upstreams)
        .guarded(&[]);

    handler
        .handle(bound(&routing_url("stub"), id, None))
        .await
        .unwrap();

    let change = only_change(&guarded.inner);
    assert_eq!(
        saved(&change)
            .parts()
            .binding
            .as_ref()
            .map(|binding| binding.upstream_id),
        Some(id)
    );
    assert_eq!(guarded.attempts.offered(), Vec::<RejectedAttempt>::new());
}
