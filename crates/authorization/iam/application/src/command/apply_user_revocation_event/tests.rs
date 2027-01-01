use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, AssignmentScope, ChangeId, ChangeStatement, DecisionEffect, IamUnitOfWork,
    InboundOutcome, RevocationSource, RevocationStatement, RoleKind, RoleRepository, SessionId,
    SystemComponent, TokenLifetimeFloor, UserEventPosition, UserRevocationEvent,
    UserRevocationKind, UserRoleRepository,
};
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::log::LogRecorder;
use test_support::role::role;
use test_support::seed::TestRng;
use test_support::token_lifetime_floor::FakeTokenLifetimeFloor;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::user_role::{FakeUserRoleRepository, user_role, user_subject};

use super::{
    ApplyUserRevocationEventCommand, ApplyUserRevocationEventCommandHandler,
    ApplyUserRevocationPorts, ApplyUserRevocationSettings,
};
use crate::error::IamError;
use crate::log_fixtures::entries;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";
const EVENT: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";
/// The longest token lifetime, the doubled skew allowance and the prune margin, in seconds.
const MARGIN: u64 = 900 + 120 + 60;
const SKEW: Duration = Duration::from_secs(30);

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(600_000))
        .unwrap()
}

fn after(base: SystemTime, seconds: u64) -> SystemTime {
    base.checked_add(Duration::from_secs(seconds)).unwrap()
}

fn user() -> Uuid {
    Uuid::parse(USER).unwrap()
}

fn event(kind: UserRevocationKind) -> UserRevocationEvent {
    UserRevocationEvent {
        event_id: Uuid::parse(EVENT).unwrap(),
        user: user(),
        kind,
        occurred_at: after(at(), 5),
    }
}

fn command(kind: UserRevocationKind) -> ApplyUserRevocationEventCommand {
    ApplyUserRevocationEventCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        event: event(kind),
        position: UserEventPosition {
            topic: "user.events.v1".to_owned(),
            partition: 1,
            offset: 12,
        },
    }
}

struct Fixture {
    handler: ApplyUserRevocationEventCommandHandler,
    unit_of_work: Arc<FakeIamUnitOfWork>,
}

fn fixture(
    roles: Vec<iam_domain::RoleParts>,
    assignments: Vec<iam_domain::UserRoleParts>,
) -> Fixture {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    Fixture {
        handler: handler(
            Arc::<FakeIamUnitOfWork>::clone(&unit_of_work),
            Arc::new(FakeRoleRepository::holding(roles)),
            Arc::new(FakeUserRoleRepository::holding(assignments)),
        ),
        unit_of_work,
    }
}

type FakeRoleRepository = test_support::role::FakeRoleRepository;

fn handler(
    unit_of_work: Arc<dyn IamUnitOfWork>,
    roles: Arc<dyn RoleRepository>,
    user_roles: Arc<dyn UserRoleRepository>,
) -> ApplyUserRevocationEventCommandHandler {
    handler_with_floor(
        unit_of_work,
        roles,
        user_roles,
        FakeTokenLifetimeFloor::new(),
    )
}

fn handler_with_floor(
    unit_of_work: Arc<dyn IamUnitOfWork>,
    roles: Arc<dyn RoleRepository>,
    user_roles: Arc<dyn UserRoleRepository>,
    floor: FakeTokenLifetimeFloor,
) -> ApplyUserRevocationEventCommandHandler {
    let floor: Arc<dyn TokenLifetimeFloor> = Arc::new(floor);
    ApplyUserRevocationEventCommandHandler::new(
        ApplyUserRevocationPorts {
            unit_of_work,
            floor,
            user_roles,
            roles,
            clock: Arc::new(FixedClock::at(at())),
            uuid_generator: Arc::new(SequenceUuidGenerator::starting_at(1)),
        },
        ApplyUserRevocationSettings {
            configured_lifetime: Duration::from_mins(15),
            clock_skew: SKEW,
        },
    )
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(
        ApplyUserRevocationEventCommand::NAME,
        "ApplyUserRevocationEventCommand"
    );
}

#[tokio::test]
async fn a_revoked_session_is_recorded_with_the_source_user_service_and_the_actor_of_the_consumer()
{
    let fixture = fixture(Vec::new(), Vec::new());
    let session = SessionId::new("sid-1").unwrap();

    fixture
        .handler
        .handle(command(UserRevocationKind::SessionRevoked {
            session: session.clone(),
        }))
        .await
        .unwrap();

    let committed = fixture.unit_of_work.committed();
    let change = committed.first().unwrap();
    let parts = change.parts();
    assert_eq!(parts.effect, DecisionEffect::RevocationClass);
    let [
        ChangeStatement::SaveRevocation(recorded),
        ChangeStatement::SaveRevocation(statement),
    ] = parts.statements.as_slice()
    else {
        panic!("the consumed event and one revocation");
    };
    let RevocationStatement::Inbound(inbound) = recorded.as_ref() else {
        panic!("the record of the consumed event");
    };
    assert_eq!(inbound.event_id, Uuid::parse(EVENT).unwrap());
    assert_eq!(inbound.outcome, InboundOutcome::Applied);
    assert_eq!(inbound.event_type, "user.session.revoked");
    assert_eq!((inbound.partition, inbound.offset), (1, 12));
    let RevocationStatement::Session(revocation) = statement.as_ref() else {
        panic!("a session revocation");
    };
    assert_eq!(revocation.session, session);
    assert_eq!(revocation.user, user());
    assert_eq!(revocation.source, RevocationSource::UserService);
    assert_eq!(
        revocation.revoked_by,
        ActorRef::System(SystemComponent::UserService)
    );
    assert_eq!(revocation.prune_after, after(at(), MARGIN));
    assert_eq!(
        parts.events.first().unwrap().parts().event_type.as_str(),
        "iam.session.revoked"
    );
    assert_eq!(parts.audit.parts().action.as_str(), "session.revoke");
    assert_eq!(parts.audit.parts().actor.to_string(), "system:user-service");
}

#[tokio::test]
async fn an_all_sessions_event_sets_the_cutoff_to_the_time_of_the_event_plus_the_skew() {
    let fixture = fixture(Vec::new(), Vec::new());

    fixture
        .handler
        .handle(command(UserRevocationKind::AllSessionsRevoked))
        .await
        .unwrap();

    let committed = fixture.unit_of_work.committed();
    let parts = committed.first().unwrap().parts();
    let Some(ChangeStatement::SaveRevocation(statement)) = parts.statements.get(1) else {
        panic!("a revocation statement after the consumed event");
    };
    let RevocationStatement::UserCutoff(cutoff) = statement.as_ref() else {
        panic!("a user cut-off");
    };
    assert_eq!(cutoff.user, user());
    assert_eq!(cutoff.tokens_valid_after, after(at(), 5 + 30));
    assert_eq!(cutoff.source, RevocationSource::UserService);
    assert_eq!(cutoff.updated_at, at());
    assert_eq!(cutoff.prune_after, after(at(), 5 + 30 + MARGIN));
    assert_eq!(
        parts.events.first().unwrap().parts().event_type.as_str(),
        "iam.user_tokens.cut_off"
    );
    assert_eq!(parts.audit.parts().action.as_str(), "user_tokens.cut_off");
}

#[tokio::test]
async fn a_refresh_token_theft_cuts_the_user_off_like_an_all_sessions_event() {
    let fixture = fixture(Vec::new(), Vec::new());

    fixture
        .handler
        .handle(command(UserRevocationKind::RefreshTokenTheftDetected))
        .await
        .unwrap();

    let committed = fixture.unit_of_work.committed();
    let parts = committed.first().unwrap().parts();
    assert_eq!(
        parts.events.first().unwrap().parts().event_type.as_str(),
        "iam.user_tokens.cut_off"
    );
    assert_eq!(parts.statements.len(), 2);
}

#[tokio::test]
async fn a_deleted_user_is_cut_off_and_loses_every_assignment() {
    let mut rng = TestRng::from_env();
    let billing = role(&mut rng, "Billing", RoleKind::Custom);
    let support = role(&mut rng, "Support", RoleKind::Custom);
    let subject = iam_domain::SubjectRef::user(user());
    let first = user_role(
        &mut rng,
        billing.parts().id,
        subject.clone(),
        AssignmentScope::Global,
    );
    let second = user_role(
        &mut rng,
        support.parts().id,
        subject,
        AssignmentScope::Global,
    );
    let other = user_subject(&mut rng);
    let stranger = user_role(&mut rng, support.parts().id, other, AssignmentScope::Global);
    let fixture = fixture(
        vec![billing.parts().clone(), support.parts().clone()],
        vec![
            first.parts().clone(),
            second.parts().clone(),
            stranger.parts().clone(),
        ],
    );

    fixture
        .handler
        .handle(command(UserRevocationKind::UserDeleted))
        .await
        .unwrap();

    let committed = fixture.unit_of_work.committed();
    let change = committed.first().unwrap();
    let parts = change.parts();
    assert_eq!(parts.statements.len(), 4);
    let types: Vec<&str> = parts
        .events
        .iter()
        .map(|envelope| envelope.parts().event_type.as_str())
        .collect();
    assert_eq!(
        types,
        [
            "iam.user_tokens.cut_off",
            "iam.user_role.revoked",
            "iam.user_role.revoked"
        ]
    );
    assert_eq!(change.revoked_assignments(), Some(2));
    let audits = change.audits(iam_domain::PolicyVersion::new(1).unwrap());
    assert_eq!(audits.len(), 3);
    assert!(
        audits
            .iter()
            .all(|audit| audit.parts().actor.to_string() == "system:user-service")
    );
    let actions: Vec<&str> = audits
        .iter()
        .map(|audit| audit.parts().action.as_str())
        .collect();
    assert_eq!(
        actions,
        [
            "user_tokens.cut_off",
            "user_role.revoke",
            "user_role.revoke"
        ]
    );
}

#[tokio::test]
async fn an_assignment_whose_role_is_gone_is_left_alone() {
    let mut rng = TestRng::from_env();
    let gone = role(&mut rng, "Gone", RoleKind::Custom);
    let held = user_role(
        &mut rng,
        gone.parts().id,
        iam_domain::SubjectRef::user(user()),
        AssignmentScope::Global,
    );
    let fixture = fixture(Vec::new(), vec![held.parts().clone()]);

    fixture
        .handler
        .handle(command(UserRevocationKind::UserDeleted))
        .await
        .unwrap();

    let committed = fixture.unit_of_work.committed();
    let change = committed.first().unwrap();
    assert_eq!(change.parts().statements.len(), 2);
    assert_eq!(change.revoked_assignments(), Some(0));
}

#[tokio::test]
async fn an_event_that_was_applied_before_changes_nothing_and_is_not_an_error() {
    let fixture = fixture(Vec::new(), Vec::new());
    let kind = UserRevocationKind::AllSessionsRevoked;
    let (log, _guard) = LogRecorder::install();

    fixture.handler.handle(command(kind.clone())).await.unwrap();
    let again = fixture.handler.handle(command(kind)).await;

    assert!(again.is_ok());
    assert_eq!(fixture.unit_of_work.committed().len(), 1);
    assert_eq!(
        entries(&log),
        ["DEBUG a User service event that was applied before was delivered again"]
    );
}

#[tokio::test]
async fn a_storage_failure_is_an_error_so_that_the_offset_is_not_committed() {
    let unit_of_work: Arc<dyn IamUnitOfWork> = Arc::new(FakeIamUnitOfWork::failing());
    let handler = handler(
        unit_of_work,
        Arc::new(FakeRoleRepository::new()),
        Arc::new(FakeUserRoleRepository::new()),
    );

    let result = handler
        .handle(command(UserRevocationKind::AllSessionsRevoked))
        .await;

    assert!(matches!(result, Err(IamError::Storage(_))));
}

#[tokio::test]
async fn an_unreadable_assignment_list_is_an_error() {
    let unit_of_work: Arc<dyn IamUnitOfWork> = Arc::new(FakeIamUnitOfWork::new());
    let handler = handler(
        unit_of_work,
        Arc::new(FakeRoleRepository::new()),
        Arc::new(FakeUserRoleRepository::failing()),
    );

    let result = handler
        .handle(command(UserRevocationKind::UserDeleted))
        .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn a_cutoff_that_cannot_be_represented_is_an_error() {
    let fixture = fixture(Vec::new(), Vec::new());
    let mut far = command(UserRevocationKind::AllSessionsRevoked);
    far.event.occurred_at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::new(u64::MAX / 2, 0))
        .unwrap();

    let result = fixture.handler.handle(far).await;

    assert!(result.is_err());
    assert_eq!(fixture.unit_of_work.committed(), Vec::new());
}

#[tokio::test]
async fn a_token_lifetime_floor_above_the_configured_lifetime_lengthens_the_pruning_time() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let handler = handler_with_floor(
        Arc::<FakeIamUnitOfWork>::clone(&unit_of_work),
        Arc::new(FakeRoleRepository::new()),
        Arc::new(FakeUserRoleRepository::new()),
        FakeTokenLifetimeFloor::holding(Duration::from_hours(2)),
    );

    handler
        .handle(command(UserRevocationKind::SessionRevoked {
            session: SessionId::new("sid-1").unwrap(),
        }))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let [_, ChangeStatement::SaveRevocation(statement)] =
        committed.first().unwrap().parts().statements.as_slice()
    else {
        panic!("the consumed event and one revocation");
    };
    let RevocationStatement::Session(revocation) = statement.as_ref() else {
        panic!("a session revocation");
    };
    assert!(revocation.prune_after > after(at(), MARGIN));
}

#[tokio::test]
async fn a_deleted_user_without_assignments_is_cut_off_and_nothing_else_changes() {
    let fixture = fixture(Vec::new(), Vec::new());

    fixture
        .handler
        .handle(command(UserRevocationKind::UserDeleted))
        .await
        .unwrap();

    let committed = fixture.unit_of_work.committed();
    assert_eq!(committed.first().unwrap().revoked_assignments(), Some(0));
}
