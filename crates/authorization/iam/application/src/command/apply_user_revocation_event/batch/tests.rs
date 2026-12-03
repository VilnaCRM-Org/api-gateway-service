use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use iam_domain::{
    AssignmentScope, BatchOutcome, ChangeId, IamChange, IamUnitOfWork, PolicyVersion, PrunePolicy,
    RepositoryError, RoleKind, SessionId, SubjectRef, TokenLifetimeFloor, UserEventPosition,
    UserRevocationEvent, UserRevocationKind, WriteMode,
};
use shared_domain::Uuid;
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::role::{FakeRoleRepository, role};
use test_support::seed::TestRng;
use test_support::token_lifetime_floor::FakeTokenLifetimeFloor;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::user_role::{FakeUserRoleRepository, user_role};

use super::UserRevocationApplier as _;
use crate::command::apply_user_revocation_event::{
    ApplyUserRevocationEventCommand, ApplyUserRevocationEventCommandHandler,
    ApplyUserRevocationPorts, ApplyUserRevocationSettings,
};
use crate::error::IamError;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(600_000))
        .unwrap()
}

fn command(index: u128) -> ApplyUserRevocationEventCommand {
    let kind = UserRevocationKind::SessionRevoked {
        session: SessionId::new(&format!("sid-{index}")).unwrap(),
    };
    command_of(index, kind)
}

fn command_of(index: u128, kind: UserRevocationKind) -> ApplyUserRevocationEventCommand {
    // Every event is about a user of its own, as events of one batch usually are.
    let user = Uuid::parse(&format!("00000000-0000-7000-a000-{index:012}")).unwrap();
    command_for(index, user, kind)
}

fn command_for(
    index: u128,
    user: Uuid,
    kind: UserRevocationKind,
) -> ApplyUserRevocationEventCommand {
    let change = Uuid::parse(&format!("00000000-0000-7000-8000-{index:012}")).unwrap();
    ApplyUserRevocationEventCommand {
        change_id: ChangeId::from_uuid(change),
        event: UserRevocationEvent {
            event_id: Uuid::parse(&format!("00000000-0000-7000-9000-{index:012}")).unwrap(),
            user,
            kind,
            occurred_at: at(),
        },
        position: UserEventPosition {
            topic: "user.events.v1".to_owned(),
            partition: 0,
            offset: i64::try_from(index).unwrap(),
        },
    }
}

/// A unit of work that answers a batch with the outcomes it was given and counts what it was
/// handed.
#[derive(Debug)]
struct ScriptedBatch {
    answer: Mutex<Option<Result<Vec<BatchOutcome>, RepositoryError>>>,
    handed: Mutex<Vec<usize>>,
}

impl ScriptedBatch {
    fn answering(answer: Result<Vec<BatchOutcome>, RepositoryError>) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(Some(answer)),
            handed: Mutex::new(Vec::new()),
        })
    }

    fn handed(&self) -> Vec<usize> {
        self.handed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait::async_trait]
impl IamUnitOfWork for ScriptedBatch {
    async fn commit(
        &self,
        _change: IamChange,
        _write_mode: WriteMode,
    ) -> Result<iam_domain::ChangeReceipt, RepositoryError> {
        panic!("the batch commits through commit_batch")
    }

    async fn commit_batch(
        &self,
        changes: Vec<IamChange>,
        write_mode: WriteMode,
    ) -> Result<Vec<BatchOutcome>, RepositoryError> {
        assert_eq!(write_mode, WriteMode::Published);
        self.handed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(changes.len());
        self.answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .expect("one batch")
    }
}

fn handler_over(
    unit_of_work: Arc<dyn IamUnitOfWork>,
    floor: FakeTokenLifetimeFloor,
) -> ApplyUserRevocationEventCommandHandler {
    handler_holding(
        unit_of_work,
        floor,
        FakeUserRoleRepository::holding(Vec::new()),
    )
}

fn handler_holding(
    unit_of_work: Arc<dyn IamUnitOfWork>,
    floor: FakeTokenLifetimeFloor,
    user_roles: FakeUserRoleRepository,
) -> ApplyUserRevocationEventCommandHandler {
    let floor: Arc<dyn TokenLifetimeFloor> = Arc::new(floor);
    ApplyUserRevocationEventCommandHandler::new(
        ApplyUserRevocationPorts {
            unit_of_work,
            floor,
            user_roles: Arc::new(user_roles),
            roles: Arc::new(FakeRoleRepository::holding(Vec::new())),
            clock: Arc::new(FixedClock::at(at())),
            uuid_generator: Arc::new(SequenceUuidGenerator::starting_at(1)),
        },
        ApplyUserRevocationSettings {
            configured_lifetime: Duration::from_mins(15),
            clock_skew: Duration::from_secs(30),
        },
    )
}

/// The receipt of the change of event `index`, at policy version `version`.
async fn receipt_of(index: u128, version: i64) -> BatchOutcome {
    let handler = handler_over(
        Arc::new(FakeIamUnitOfWork::new()),
        FakeTokenLifetimeFloor::new(),
    );
    let plan = super::plan(
        &handler,
        vec![command(index)],
        PrunePolicy::new(Duration::from_mins(15)),
        at(),
    )
    .await;
    let change = plan.changes.into_iter().next().unwrap();
    Ok(change.receipt(PolicyVersion::new(version).unwrap()))
}

fn versions(outcomes: Vec<super::EventApplied>) -> Vec<Option<i64>> {
    outcomes
        .into_iter()
        .map(|outcome| outcome.unwrap().map(PolicyVersion::value))
        .collect()
}

fn is_retryable(outcome: Option<&super::EventApplied>) -> bool {
    outcome.is_some_and(|outcome| outcome.as_ref().is_err_and(|error| !error.is_refusal()))
}

#[tokio::test]
async fn an_empty_batch_commits_nothing() {
    let unit_of_work = ScriptedBatch::answering(Ok(Vec::new()));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler.apply_batch(Vec::new()).await;

    assert!(outcomes.is_empty());
    assert_eq!(unit_of_work.handed(), Vec::<usize>::new());
}

#[tokio::test]
async fn the_changes_of_a_batch_are_committed_together_and_report_their_versions_in_order() {
    let unit_of_work = ScriptedBatch::answering(Ok(vec![
        receipt_of(1, 5).await,
        receipt_of(2, 6).await,
        receipt_of(3, 7).await,
    ]));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler
        .apply_batch(vec![command(1), command(2), command(3)])
        .await;

    assert_eq!(unit_of_work.handed(), [3]);
    assert_eq!(versions(outcomes), [Some(5), Some(6), Some(7)]);
}

#[tokio::test]
async fn a_redelivered_event_is_applied_already_and_a_refused_one_does_not_end_the_batch() {
    let unit_of_work = ScriptedBatch::answering(Ok(vec![
        Err(RepositoryError::AlreadyExists),
        Err(RepositoryError::Refused("check violation".into())),
        receipt_of(3, 9).await,
    ]));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler
        .apply_batch(vec![command(1), command(2), command(3)])
        .await;

    let [first, second, third] = outcomes.as_slice() else {
        panic!("one outcome per event");
    };
    assert!(matches!(first, Ok(None)));
    assert!(second.as_ref().is_err_and(IamError::is_refusal));
    assert_eq!(third.as_ref().unwrap().map(PolicyVersion::value), Some(9));
}

#[tokio::test]
async fn the_first_failure_that_a_retry_may_change_is_the_last_outcome() {
    let unit_of_work = ScriptedBatch::answering(Ok(vec![
        receipt_of(1, 5).await,
        Err(RepositoryError::Unavailable("the pool timed out".into())),
    ]));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler
        .apply_batch(vec![command(1), command(2), command(3)])
        .await;

    assert_eq!(outcomes.len(), 2);
    assert!(outcomes.first().is_some_and(Result::is_ok));
    assert!(is_retryable(outcomes.get(1)));
}

#[tokio::test]
async fn a_transaction_that_cannot_commit_applies_nothing_and_may_be_retried() {
    let unit_of_work = ScriptedBatch::answering(Err(RepositoryError::Refused("deferred".into())));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler.apply_batch(vec![command(1), command(2)]).await;

    assert_eq!(outcomes.len(), 1);
    assert!(is_retryable(outcomes.first()));
}

#[tokio::test]
async fn an_unreadable_floor_ends_the_batch_before_anything_is_committed() {
    let unit_of_work = ScriptedBatch::answering(Ok(Vec::new()));
    let floor = FakeTokenLifetimeFloor::new();
    floor.fail(true);
    let handler = handler_over(Arc::<ScriptedBatch>::clone(&unit_of_work), floor);

    let outcomes = handler.apply_batch(vec![command(1), command(2)]).await;

    assert_eq!(outcomes.len(), 1);
    assert!(is_retryable(outcomes.first()));
    assert_eq!(unit_of_work.handed(), Vec::<usize>::new());
}

#[tokio::test]
async fn the_default_batch_of_a_unit_of_work_commits_each_change_in_order() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let handler = handler_over(
        Arc::<FakeIamUnitOfWork>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler
        .apply_batch(vec![command(1), command(2), command(3)])
        .await;

    assert_eq!(versions(outcomes), [Some(1), Some(2), Some(3)]);
    assert_eq!(unit_of_work.committed().len(), 3);
}

#[tokio::test]
async fn a_failing_unit_of_work_ends_the_default_batch_at_its_first_change() {
    let handler = handler_over(
        Arc::new(FakeIamUnitOfWork::failing()),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler.apply_batch(vec![command(1), command(2)]).await;

    assert_eq!(outcomes.len(), 1);
    assert!(is_retryable(outcomes.first()));
}

#[tokio::test]
async fn an_event_whose_change_cannot_be_built_ends_the_batch_and_commits_nothing() {
    let unit_of_work = ScriptedBatch::answering(Ok(Vec::new()));
    let handler = handler_holding(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
        FakeUserRoleRepository::failing(),
    );

    let outcomes = handler
        .apply_batch(vec![
            command_of(1, UserRevocationKind::UserDeleted),
            command(2),
        ])
        .await;

    assert_eq!(outcomes.len(), 1);
    assert!(is_retryable(outcomes.first()));
    assert_eq!(unit_of_work.handed(), Vec::<usize>::new());
}

#[tokio::test]
async fn a_commit_that_answers_fewer_outcomes_than_changes_settles_only_those_answered() {
    let unit_of_work = ScriptedBatch::answering(Ok(vec![receipt_of(1, 5).await]));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );

    let outcomes = handler.apply_batch(vec![command(1), command(2)]).await;

    assert_eq!(unit_of_work.handed(), [2]);
    assert_eq!(versions(outcomes), [Some(5)]);
}

#[tokio::test]
async fn an_event_that_is_refused_before_the_commit_does_not_end_the_batch() {
    let unit_of_work = ScriptedBatch::answering(Ok(vec![receipt_of(2, 8).await]));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );
    let mut out_of_range = command_of(1, UserRevocationKind::AllSessionsRevoked);
    out_of_range.event.occurred_at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(i64::MAX.unsigned_abs()))
        .unwrap();

    let outcomes = handler.apply_batch(vec![out_of_range, command(2)]).await;

    let [first, second] = outcomes.as_slice() else {
        panic!("one outcome per event");
    };
    assert!(first.as_ref().is_err_and(IamError::is_refusal));
    assert_eq!(second.as_ref().unwrap().map(PolicyVersion::value), Some(8));
    assert_eq!(unit_of_work.handed(), [1]);
}

#[tokio::test]
async fn an_event_about_a_user_that_is_in_the_batch_already_ends_it_without_an_error() {
    let unit_of_work =
        ScriptedBatch::answering(Ok(vec![receipt_of(1, 5).await, receipt_of(2, 6).await]));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );
    let other = Uuid::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ac").unwrap();
    let deleted = |index, user| command_for(index, user, UserRevocationKind::UserDeleted);
    let mine = Uuid::parse(USER).unwrap();

    let outcomes = handler
        .apply_batch(vec![
            deleted(1, mine),
            deleted(2, other),
            deleted(3, mine),
            deleted(4, other),
        ])
        .await;

    assert_eq!(unit_of_work.handed(), [2]);
    assert_eq!(versions(outcomes), [Some(5), Some(6)]);
}

/// The receipts of the changes of events `1..=count`, at the policy versions `1..=count`.
async fn receipts(count: u128) -> Vec<BatchOutcome> {
    let mut answered = Vec::new();
    for index in 1..=count {
        answered.push(receipt_of(index, i64::try_from(index).unwrap()).await);
    }
    answered
}

fn session_of(index: u128, user: Uuid) -> ApplyUserRevocationEventCommand {
    let session = SessionId::new(&format!("sid-{index}")).unwrap();
    command_for(index, user, UserRevocationKind::SessionRevoked { session })
}

#[tokio::test]
async fn the_session_events_of_one_user_are_committed_in_one_batch_in_event_order() {
    let unit_of_work = ScriptedBatch::answering(Ok(receipts(50).await));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );
    let mine = Uuid::parse(USER).unwrap();

    let outcomes = handler
        .apply_batch((1..=50).map(|index| session_of(index, mine)).collect())
        .await;

    assert_eq!(unit_of_work.handed(), [50]);
    assert_eq!(
        versions(outcomes),
        (1..=50).map(Some).collect::<Vec<Option<i64>>>()
    );
}

#[tokio::test]
async fn the_cutoffs_and_session_events_of_one_user_share_a_batch() {
    let unit_of_work = ScriptedBatch::answering(Ok(receipts(3).await));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );
    let mine = Uuid::parse(USER).unwrap();

    let outcomes = handler
        .apply_batch(vec![
            session_of(1, mine),
            command_for(2, mine, UserRevocationKind::AllSessionsRevoked),
            command_for(3, mine, UserRevocationKind::RefreshTokenTheftDetected),
        ])
        .await;

    assert_eq!(unit_of_work.handed(), [3]);
    assert_eq!(versions(outcomes), [Some(1), Some(2), Some(3)]);
}

#[tokio::test]
async fn the_deletion_of_a_user_that_is_in_the_batch_already_ends_it_before_the_deletion() {
    let unit_of_work = ScriptedBatch::answering(Ok(receipts(2).await));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );
    let mine = Uuid::parse(USER).unwrap();
    let other = Uuid::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ac").unwrap();

    let outcomes = handler
        .apply_batch(vec![
            session_of(1, mine),
            session_of(2, other),
            command_for(3, mine, UserRevocationKind::UserDeleted),
            session_of(4, other),
        ])
        .await;

    assert_eq!(unit_of_work.handed(), [2]);
    assert_eq!(versions(outcomes), [Some(1), Some(2)]);
}

#[tokio::test]
async fn an_event_about_a_user_that_the_batch_deletes_ends_it() {
    let unit_of_work = ScriptedBatch::answering(Ok(receipts(2).await));
    let handler = handler_over(
        Arc::<ScriptedBatch>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
    );
    let mine = Uuid::parse(USER).unwrap();
    let other = Uuid::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ac").unwrap();

    let outcomes = handler
        .apply_batch(vec![
            command_for(1, mine, UserRevocationKind::UserDeleted),
            session_of(2, other),
            session_of(3, mine),
        ])
        .await;

    assert_eq!(unit_of_work.handed(), [2]);
    assert_eq!(versions(outcomes), [Some(1), Some(2)]);
}

#[tokio::test]
async fn the_deletions_of_a_batch_read_each_role_once() {
    let mut rng = TestRng::from_env();
    let support = role(&mut rng, "Support", RoleKind::Custom);
    let mine = Uuid::parse(USER).unwrap();
    let other = Uuid::parse("0190f2a8-7b3c-7d4e-8f10-1234567890ac").unwrap();
    let held = |rng: &mut TestRng, user| {
        user_role(
            rng,
            support.parts().id,
            SubjectRef::user(user),
            AssignmentScope::Global,
        )
        .parts()
        .clone()
    };
    let assignments = vec![held(&mut rng, mine), held(&mut rng, other)];
    let roles = Arc::new(FakeRoleRepository::holding(vec![support.parts().clone()]));
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let mut handler = handler_holding(
        Arc::<FakeIamUnitOfWork>::clone(&unit_of_work),
        FakeTokenLifetimeFloor::new(),
        FakeUserRoleRepository::holding(assignments),
    );
    handler.ports.roles = Arc::<FakeRoleRepository>::clone(&roles);

    let outcomes = handler
        .apply_batch(vec![
            command_for(1, mine, UserRevocationKind::UserDeleted),
            command_for(2, other, UserRevocationKind::UserDeleted),
        ])
        .await;

    assert_eq!(versions(outcomes), [Some(1), Some(2)]);
    assert_eq!(roles.lookups(), 1);
    let revoked: Vec<Option<u32>> = unit_of_work
        .committed()
        .iter()
        .map(IamChange::revoked_assignments)
        .collect();
    assert_eq!(revoked, [Some(1), Some(1)]);
}
