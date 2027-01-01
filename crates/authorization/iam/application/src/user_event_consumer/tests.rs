use crate::log_fixtures::entries;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use iam_domain::{
    ContainerState, GatewayPod, GlobalTokenCutoff, InboundEvent, InboundOutcome, PolicyVersion,
    RepositoryError, RevocationRepository, SessionId, SessionRevocation, SessionRevocationId,
    SessionRevocationSearch, UserEventPosition, UserEventRecord, UserEventSource,
    UserEventSourceError, UserRevocationEvent, UserRevocationKind, UserTokenCutoff,
};
use shared_domain::{Command as _, Uuid};
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::log::LogRecorder;
use test_support::propagation_store::FakePropagationStore;
use tokio::sync::watch;

use super::{
    RevocationFence, UserEventConsumer, UserEventConsumerPorts, UserEventConsumerSettings,
    UserEventLagGauge,
};
use crate::command::apply_user_revocation_event::{
    ApplyUserRevocationEventCommand, EventApplied, UserRevocationApplier,
};
use crate::error::IamError;
use crate::sync_fence_coordinator::{SyncFenceCoordinator, SyncFencePorts, SyncFenceSettings};
use crate::sync_fence_fixtures::{Behaviour, FakeLister, FakePoller};

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const RETRY: Duration = Duration::from_millis(200);

fn user() -> Uuid {
    Uuid::parse(USER).unwrap()
}

fn position(offset: i64) -> UserEventPosition {
    UserEventPosition {
        topic: "user.events.v1".to_owned(),
        partition: 0,
        offset,
    }
}

fn event_id(value: u128) -> Uuid {
    Uuid::parse(&format!("00000000-0000-7000-8000-{value:012}")).unwrap()
}

fn revocation(id: u128, offset: i64) -> UserEventRecord {
    UserEventRecord::Revocation {
        event: UserRevocationEvent {
            event_id: event_id(id),
            user: user(),
            kind: UserRevocationKind::SessionRevoked {
                session: SessionId::new("sid-1").unwrap(),
            },
            occurred_at: SystemTime::UNIX_EPOCH,
        },
        position: position(offset),
    }
}

/// A source that hands out the prepared polls and then never answers; it counts its commits.
#[derive(Debug, Default)]
struct FakeSource {
    polls: Mutex<VecDeque<Result<Vec<UserEventRecord>, ()>>>,
    commits: AtomicUsize,
    closes: AtomicUsize,
    failing_commits: bool,
}

impl FakeSource {
    fn with(polls: Vec<Result<Vec<UserEventRecord>, ()>>) -> Arc<Self> {
        Arc::new(Self {
            polls: Mutex::new(polls.into()),
            ..Self::default()
        })
    }

    fn commits(&self) -> usize {
        self.commits.load(Ordering::SeqCst)
    }

    fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl UserEventSource for FakeSource {
    async fn poll(&self) -> Result<Vec<UserEventRecord>, UserEventSourceError> {
        let next = self
            .polls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match next {
            Some(Ok(records)) => Ok(records),
            Some(Err(())) => Err(UserEventSourceError("the broker is away".into())),
            None => std::future::pending().await,
        }
    }

    async fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
    }

    async fn commit(&self) -> Result<(), UserEventSourceError> {
        self.commits.fetch_add(1, Ordering::SeqCst);
        if self.failing_commits {
            return Err(UserEventSourceError("the coordinator moved".into()));
        }
        Ok(())
    }
}

/// An applier that applies events in memory: it records each command and each batch, and counts
/// up the policy version of an event; an event id it has seen again leaves none. Like the real
/// one, it stops after the first failure that a retry may change.
#[derive(Debug, Default)]
struct FakeHandler {
    state: Mutex<HandlerState>,
}

#[derive(Debug, Default)]
struct HandlerState {
    seen: Vec<ApplyUserRevocationEventCommand>,
    batches: Vec<usize>,
    failures_left: usize,
    failing_event: Option<Uuid>,
    refused: Vec<Uuid>,
    silent: bool,
    one_per_user: bool,
    version: i64,
}

impl FakeHandler {
    fn failing_first(times: usize) -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().failures_left = times;
        handler
    }

    fn failing_at(event_id: Uuid) -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().failing_event = Some(event_id);
        handler
    }

    fn refusing(event_ids: Vec<Uuid>) -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().refused = event_ids;
        handler
    }

    /// An applier that answers no outcome at all.
    fn silent() -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().silent = true;
        handler
    }

    /// An applier that, like the real one, leaves out the first event about a user that an
    /// earlier event of the batch is about, without an error.
    fn one_per_user() -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().one_per_user = true;
        handler
    }

    fn state(&self) -> std::sync::MutexGuard<'_, HandlerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seen(&self) -> Vec<ApplyUserRevocationEventCommand> {
        self.state().seen.clone()
    }

    /// The number of commands of each batch that the applier received.
    fn batches(&self) -> Vec<usize> {
        self.state().batches.clone()
    }

    fn apply_one(&self, command: &ApplyUserRevocationEventCommand) -> EventApplied {
        let mut state = self.state();
        state.seen.push(command.clone());
        if state.failures_left > 0 {
            state.failures_left = state.failures_left.saturating_sub(1);
            return Err(IamError::Conflict);
        }
        if state.failing_event == Some(command.event.event_id) {
            state.failing_event = None;
            return Err(IamError::Conflict);
        }
        if state.refused.contains(&command.event.event_id) {
            return Err(IamError::Internal("the timestamp is out of range".into()));
        }
        let again = state
            .seen
            .iter()
            .filter(|seen| seen.event.event_id == command.event.event_id)
            .count()
            > 1;
        if again {
            return Ok(None);
        }
        state.version = state.version.saturating_add(1);
        Ok(Some(PolicyVersion::new(state.version)?))
    }
}

#[async_trait]
impl UserRevocationApplier for FakeHandler {
    async fn apply_batch(
        &self,
        commands: Vec<ApplyUserRevocationEventCommand>,
    ) -> Vec<EventApplied> {
        self.state().batches.push(commands.len());
        if self.state().silent {
            return Vec::new();
        }
        let one_per_user = self.state().one_per_user;
        let mut users = Vec::new();
        let mut outcomes = Vec::new();
        for command in commands {
            if one_per_user {
                if users.contains(&command.event.user) {
                    break;
                }
                users.push(command.event.user);
            }
            let outcome = self.apply_one(&command);
            let ends = outcome
                .as_ref()
                .err()
                .is_some_and(|error| !error.is_refusal());
            outcomes.push(outcome);
            if ends {
                break;
            }
        }
        outcomes
    }
}

/// A revocation repository that records the events it was asked to record.
#[derive(Debug, Default)]
struct RecordedEvents(Mutex<Vec<InboundEvent>>, AtomicUsize);

impl RecordedEvents {
    /// Makes the next `times` writes fail.
    fn failing_first(&self, times: usize) {
        self.1.store(times, Ordering::SeqCst);
    }

    fn recorded(&self) -> Vec<InboundEvent> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl RevocationRepository for RecordedEvents {
    async fn revoke_session(&self, _revocation: &SessionRevocation) -> Result<(), RepositoryError> {
        panic!("the consumer writes through the handler")
    }

    async fn set_user_cutoff(&self, _cutoff: &UserTokenCutoff) -> Result<(), RepositoryError> {
        panic!("the consumer writes through the handler")
    }

    async fn set_global_cutoff(&self, _cutoff: &GlobalTokenCutoff) -> Result<(), RepositoryError> {
        panic!("the consumer writes through the handler")
    }

    async fn session_revocation(
        &self,
        _session: &SessionId,
    ) -> Result<Option<SessionRevocation>, RepositoryError> {
        panic!("the consumer does not read revocations")
    }

    async fn session_revocation_by_id(
        &self,
        _id: SessionRevocationId,
    ) -> Result<Option<SessionRevocation>, RepositoryError> {
        panic!("the consumer does not read revocations")
    }

    async fn search_session_revocations(
        &self,
        _search: &SessionRevocationSearch,
    ) -> Result<Vec<SessionRevocation>, RepositoryError> {
        panic!("the consumer does not read revocations")
    }

    async fn user_cutoff(&self, _user: Uuid) -> Result<Option<UserTokenCutoff>, RepositoryError> {
        panic!("the consumer does not read revocations")
    }

    async fn global_cutoff(&self) -> Result<Option<GlobalTokenCutoff>, RepositoryError> {
        panic!("the consumer does not read revocations")
    }

    async fn record_inbound_event(&self, event: &InboundEvent) -> Result<bool, RepositoryError> {
        if self
            .1
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(RepositoryError::Conflict);
        }
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
        Ok(true)
    }
}

struct Rig {
    source: Arc<FakeSource>,
    handler: Arc<FakeHandler>,
    events: Arc<RecordedEvents>,
    poller: Arc<FakePoller>,
    store: Arc<FakePropagationStore>,
    lag: UserEventLagGauge,
    consumer: UserEventConsumer,
}

/// What a rig takes from its default: a store that fails, a lister that fails.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Store,
    Lister,
}

fn rig(source: Arc<FakeSource>, handler: Arc<FakeHandler>, with_fence: bool) -> Rig {
    rig_with(source, handler, with_fence, Fault::None)
}

fn rig_with(
    source: Arc<FakeSource>,
    handler: Arc<FakeHandler>,
    with_fence: bool,
    fault: Fault,
) -> Rig {
    let lag = UserEventLagGauge::new();
    let events = Arc::new(RecordedEvents::default());
    let poller = Arc::new(FakePoller::default());
    let store = Arc::new(if fault == Fault::Store {
        FakePropagationStore::failing()
    } else {
        FakePropagationStore::new()
    });
    let boot_clock = Arc::new(FakeBootClock::new());
    let lister = Arc::new(FakeLister {
        pods: Mutex::new(vec![GatewayPod::new(
            "gateway-a".to_owned(),
            Some("10.0.0.1".to_owned()),
            9090,
            ContainerState::Running,
        )]),
        failing: fault == Fault::Lister,
    });
    let coordinator = Arc::new(SyncFenceCoordinator::new(
        SyncFencePorts {
            pods: lister,
            poller: Arc::<FakePoller>::clone(&poller),
            clock: Arc::<FakeBootClock>::clone(&boot_clock),
        },
        SyncFenceSettings {
            hard_bound: Duration::from_secs(5),
            margin: Duration::from_millis(500),
        },
    ));
    let fence = with_fence.then(|| RevocationFence {
        coordinator,
        boot_clock,
    });
    let consumer = UserEventConsumer::new(
        UserEventConsumerPorts {
            source: Arc::<FakeSource>::clone(&source),
            applier: Arc::<FakeHandler>::clone(&handler),
            revocations: Arc::<RecordedEvents>::clone(&events),
            propagation: Arc::<FakePropagationStore>::clone(&store),
            fence,
            clock: Arc::new(FixedClock::at(
                SystemTime::UNIX_EPOCH
                    .checked_add(Duration::from_secs(30))
                    .unwrap(),
            )),
            uuid_generator: Arc::new(SequenceUuidGenerator::starting_at(100)),
            lag: lag.clone(),
        },
        UserEventConsumerSettings {
            retry_delay: RETRY,
            publish_wait: Duration::from_secs(1),
        },
    );
    Rig {
        source,
        handler,
        events,
        poller,
        store,
        lag,
        consumer,
    }
}

/// Runs the consumer for `span` of paused time, then stops it and waits for it.
async fn run_for(consumer: UserEventConsumer, span: Duration) {
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(consumer.run(stopped));
    tokio::time::sleep(span).await;
    stop.send(true).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn applied_events_are_committed_after_the_batch_and_the_highest_version_is_fenced() {
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10), revocation(2, 11)])]);
    let rig = rig(source, Arc::new(FakeHandler::default()), true);
    rig.store.publish(2, 77);

    let Rig {
        source,
        handler,
        poller,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    assert_eq!(handler.seen().len(), 2);
    assert_eq!(source.commits(), 1);
    assert_eq!(poller.calls_of("gateway-a"), vec![2]);
}

#[tokio::test(start_paused = true)]
async fn an_event_of_an_unknown_type_is_recorded_as_ignored_and_a_bad_record_as_a_dead_letter() {
    let unknown = UserEventRecord::Unknown {
        event_id: event_id(9),
        event_type: "user.renamed".to_owned(),
        position: position(20),
    };
    let broken = UserEventRecord::Undecodable {
        reason: "not JSON".to_owned(),
        position: position(21),
    };
    let rig = rig(
        FakeSource::with(vec![Ok(vec![unknown, broken, revocation(3, 22)])]),
        Arc::new(FakeHandler::default()),
        false,
    );

    let Rig {
        source,
        handler,
        events,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    let recorded = events.recorded();
    let outcomes: Vec<(InboundOutcome, i64)> = recorded
        .iter()
        .map(|event| (event.outcome, event.offset))
        .collect();
    assert_eq!(
        outcomes,
        [
            (InboundOutcome::Ignored, 20),
            (InboundOutcome::DeadLetter, 21)
        ]
    );
    let first = recorded.first().unwrap();
    assert_eq!(first.event_id, event_id(9));
    assert_eq!(first.event_type, "user.renamed");
    let second = &recorded[1];
    assert_eq!(second.error.as_deref(), Some("not JSON"));
    assert_eq!(handler.seen().len(), 1);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_record_that_fails_is_logged_and_nothing_is_committed_before_it_is_applied() {
    let (log, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10), revocation(2, 11)])]);
    let rig = rig(source, FakeHandler::failing_first(1), false);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;
    assert_eq!(handler.seen().len(), 1);
    assert_eq!(source.commits(), 0);
    assert_eq!(
        entries(&log),
        [
            "WARN a user event could not be applied; it is tried again operation=user_events.apply \
             dependency=database error.kind=other error=The IAM record conflicts with its current \
             state."
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_failed_record_is_applied_after_the_pause_before_the_next_record_and_the_commit() {
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10), revocation(2, 11)])]);
    let rig = rig(source, FakeHandler::failing_first(1), false);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(600)).await;

    let offsets: Vec<i64> = handler
        .seen()
        .iter()
        .map(|command| command.position.offset)
        .collect();
    assert_eq!(offsets, [10, 10, 11]);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_poison_event_is_dead_lettered_and_the_next_revocation_applies() {
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10), revocation(2, 11)])]);
    let rig = rig(source, FakeHandler::refusing(vec![event_id(1)]), false);

    let Rig {
        source,
        handler,
        events,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    let offsets: Vec<i64> = handler
        .seen()
        .iter()
        .map(|command| command.position.offset)
        .collect();
    assert_eq!(offsets, [10, 11]);
    let recorded = events.recorded();
    assert_eq!(recorded.len(), 1);
    let dead = recorded.first().unwrap();
    assert_eq!(dead.outcome, InboundOutcome::DeadLetter);
    assert_eq!(dead.event_id, event_id(1));
    assert_eq!(dead.offset, 10);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_transient_failure_is_not_dead_lettered() {
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, FakeHandler::failing_first(1), false);

    let Rig {
        events, consumer, ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(events.recorded().len(), 0);
}

#[test]
fn only_refusals_of_the_use_case_are_deterministic() {
    assert!(IamError::Forbidden.is_refusal());
    assert!(IamError::Internal("x".into()).is_refusal());
    assert!(!IamError::Conflict.is_refusal());
    assert!(!IamError::Storage("x".into()).is_refusal());
}

#[test]
fn a_refusal_of_the_database_is_dead_lettered_and_an_unavailable_database_is_retried() {
    let refused = IamError::from(RepositoryError::Refused("check violation".into()));
    let unavailable = IamError::from(RepositoryError::Unavailable("pool timed out".into()));

    assert!(refused.is_refusal());
    assert!(!unavailable.is_refusal());
}

#[tokio::test(start_paused = true)]
async fn the_consumer_leaves_the_group_when_it_stops() {
    let rig = rig(
        FakeSource::with(Vec::new()),
        Arc::new(FakeHandler::default()),
        false,
    );

    let Rig {
        source, consumer, ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(source.closes(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_poll_is_logged_and_polled_again_after_the_pause() {
    let (log, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Err(()), Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, Arc::new(FakeHandler::default()), false);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(400)).await;

    assert_eq!(handler.seen().len(), 1);
    assert_eq!(source.commits(), 1);
    assert_eq!(
        log.failures(),
        [
            "WARN user events could not be polled operation=user_events.poll \
             dependency=message_broker error.kind=other error=the User service event source \
             failed: the broker is away"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_commit_is_logged_and_does_not_stop_the_consumer() {
    let (log, _guard) = LogRecorder::install();
    let source = Arc::new(FakeSource {
        polls: Mutex::new(VecDeque::from([
            Ok(vec![revocation(1, 10)]),
            Ok(vec![revocation(2, 11)]),
        ])),
        failing_commits: true,
        ..FakeSource::default()
    });
    let rig = rig(source, Arc::new(FakeHandler::default()), false);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    assert_eq!(handler.seen().len(), 2);
    assert_eq!(source.commits(), 2);
    let not_committed = "WARN the position of the user events was not committed \
        operation=user_events.commit dependency=message_broker error.kind=other \
        error=the User service event source failed: the coordinator moved";
    assert_eq!(log.failures(), [not_committed, not_committed]);
}

#[tokio::test(start_paused = true)]
async fn a_pod_that_does_not_answer_does_not_stall_consumption() {
    let source = FakeSource::with(vec![
        Ok(vec![revocation(1, 10)]),
        Ok(vec![revocation(2, 11)]),
        Ok(vec![revocation(3, 12)]),
    ]);
    let rig = rig(source, Arc::new(FakeHandler::default()), true);
    rig.poller.behave("gateway-a", Behaviour::Paused);
    rig.store.publish(1, 70);
    rig.store.publish(2, 71);
    rig.store.publish(3, 72);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(handler.seen().len(), 3);
    assert_eq!(source.commits(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_version_the_relay_never_publishes_is_not_fenced_and_consumption_continues() {
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, Arc::new(FakeHandler::default()), true);

    let Rig {
        source,
        poller,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(3)).await;

    assert_eq!(source.commits(), 1);
    assert_eq!(poller.calls_of("gateway-a"), Vec::<i64>::new());
}

#[tokio::test(start_paused = true)]
async fn a_redelivered_event_leaves_no_version_to_fence() {
    let source = FakeSource::with(vec![
        Ok(vec![revocation(1, 10)]),
        Ok(vec![revocation(1, 10)]),
    ]);
    let rig = rig(source, Arc::new(FakeHandler::default()), true);
    rig.store.publish(1, 70);

    let Rig {
        source,
        poller,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    assert_eq!(source.commits(), 2);
    assert_eq!(poller.calls_of("gateway-a"), vec![1]);
}

#[test]
fn the_consumer_names_its_event_commands() {
    assert_eq!(
        ApplyUserRevocationEventCommand::NAME,
        "ApplyUserRevocationEventCommand"
    );
}

#[tokio::test(start_paused = true)]
async fn the_lag_is_the_age_of_the_oldest_waiting_revocation_and_zero_once_it_is_applied() {
    use iam_domain::UserEventLagReader as _;

    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, FakeHandler::failing_first(1), false);
    let Rig { lag, consumer, .. } = rig;
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(consumer.run(stopped));

    tokio::time::sleep(Duration::from_millis(100)).await;
    let behind = lag.lag().await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let caught_up = lag.lag().await.unwrap();
    stop.send(true).unwrap();
    task.await.unwrap();

    assert!(behind > Duration::ZERO);
    assert_eq!(caught_up, Duration::ZERO);
}

#[test]
fn the_ports_print_the_source_and_the_fence_and_nothing_else() {
    let rig = rig(
        FakeSource::with(Vec::new()),
        Arc::new(FakeHandler::default()),
        true,
    );

    let printed = format!("{:?}", rig.consumer);

    assert!(printed.contains("UserEventConsumerPorts"), "{printed}");
    assert!(printed.contains("fence"), "{printed}");
}

#[tokio::test(start_paused = true)]
async fn an_empty_poll_is_not_a_failure_and_the_next_poll_follows_at_once() {
    let source = FakeSource::with(vec![Ok(Vec::new()), Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, Arc::new(FakeHandler::default()), false);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(10)).await;

    assert_eq!(handler.seen().len(), 1);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_end_of_a_fence_is_logged_as_the_revocation_propagation_metric() {
    let (logs, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, Arc::new(FakeHandler::default()), true);
    rig.store.publish(1, 70);

    run_for(rig.consumer, Duration::from_secs(1)).await;

    let lines = logs.lines();
    let metric = lines
        .iter()
        .find(|line| line.field("metric") == Some("revocation_propagation_seconds"))
        .unwrap();
    assert_eq!(metric.field("policy_version"), Some("1"));
    assert_eq!(metric.field("pods_acknowledged"), Some("1"));
    assert_eq!(metric.field("pods_timed_out"), Some("0"));
}

#[tokio::test(start_paused = true)]
async fn a_version_the_relay_never_publishes_is_logged_and_not_fenced() {
    let (logs, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig(source, Arc::new(FakeHandler::default()), true);

    run_for(rig.consumer, Duration::from_secs(3)).await;

    assert!(logs.lines().iter().any(|line| {
        line.level == tracing::Level::WARN && line.field("policy_version") == Some("1")
    }));
}

#[tokio::test(start_paused = true)]
async fn a_store_that_cannot_be_read_is_logged_and_the_version_is_not_fenced() {
    let (logs, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig_with(source, Arc::new(FakeHandler::default()), true, Fault::Store);

    let Rig {
        source,
        poller,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(3)).await;

    assert_eq!(source.commits(), 1);
    assert_eq!(poller.calls_of("gateway-a"), Vec::<i64>::new());
    assert!(logs.lines().iter().any(|line| {
        line.level == tracing::Level::WARN && line.message.contains("published offset")
    }));
}

#[tokio::test(start_paused = true)]
async fn pods_that_cannot_be_listed_are_logged_and_consumption_continues() {
    let (logs, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig_with(
        source,
        Arc::new(FakeHandler::default()),
        true,
        Fault::Lister,
    );
    rig.store.publish(1, 70);

    let Rig {
        source, consumer, ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    assert_eq!(source.commits(), 1);
    assert!(logs.lines().iter().any(|line| {
        line.level == tracing::Level::WARN && line.message.contains("could not be listed")
    }));
}

#[tokio::test(start_paused = true)]
async fn the_revocations_of_a_poll_are_applied_in_one_batch_and_a_refused_one_does_not_end_it() {
    let source = FakeSource::with(vec![Ok(vec![
        revocation(1, 10),
        revocation(2, 11),
        revocation(3, 12),
    ])]);
    let rig = rig(source, FakeHandler::refusing(vec![event_id(2)]), false);

    let Rig {
        source,
        handler,
        events,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(handler.batches(), [3]);
    assert_eq!(events.recorded().len(), 1);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_poll_larger_than_the_limit_is_cut_into_batches_of_the_limit_in_order() {
    let records = (0..250_u8)
        .map(|index| revocation(u128::from(index) + 1, i64::from(index)))
        .collect();
    let rig = rig(
        FakeSource::with(vec![Ok(records)]),
        Arc::new(FakeHandler::default()),
        false,
    );

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(handler.batches(), [50, 50, 50, 50, 50]);
    let offsets: Vec<i64> = handler
        .seen()
        .iter()
        .map(|command| command.position.offset)
        .collect();
    assert_eq!(offsets, (0..250).collect::<Vec<i64>>());
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_record_that_is_no_revocation_ends_the_run_and_keeps_the_log_order() {
    let unknown = UserEventRecord::Unknown {
        event_id: event_id(9),
        event_type: "user.renamed".to_owned(),
        position: position(11),
    };
    let rig = rig(
        FakeSource::with(vec![Ok(vec![
            revocation(1, 10),
            unknown,
            revocation(2, 12),
        ])]),
        Arc::new(FakeHandler::default()),
        false,
    );

    let Rig {
        handler,
        events,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(handler.batches(), [1, 1]);
    assert_eq!(events.recorded().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_events_before_a_transient_failure_are_settled_and_the_rest_wait_at_the_head() {
    let source = FakeSource::with(vec![Ok(vec![
        revocation(1, 10),
        revocation(2, 11),
        revocation(3, 12),
    ])]);
    let rig = rig(source, FakeHandler::failing_at(event_id(2)), false);

    let Rig {
        source,
        handler,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(600)).await;

    assert_eq!(handler.batches(), [3, 2]);
    let offsets: Vec<i64> = handler
        .seen()
        .iter()
        .map(|command| command.position.offset)
        .collect();
    assert_eq!(offsets, [10, 11, 11, 12]);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_applier_that_answers_no_event_leaves_the_batch_at_the_head_and_commits_nothing() {
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10), revocation(2, 11)])]);
    let rig = rig(source, FakeHandler::silent(), false);

    let Rig {
        source,
        handler,
        events,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_millis(100)).await;

    assert_eq!(handler.batches(), [2]);
    assert_eq!(source.commits(), 0);
    assert_eq!(events.recorded().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn the_events_a_batch_leaves_out_for_a_user_already_in_it_follow_at_once_in_the_next_batch() {
    let source = FakeSource::with(vec![Ok(vec![
        revocation(1, 10),
        revocation(2, 11),
        revocation(3, 12),
    ])]);
    let rig = rig(source, FakeHandler::one_per_user(), false);

    let Rig {
        source,
        handler,
        events,
        consumer,
        ..
    } = rig;
    // Well below the retry delay: a pause between the batches would leave events unapplied.
    run_for(consumer, RETRY / 4).await;

    assert_eq!(handler.batches(), [3, 2, 1]);
    let offsets: Vec<i64> = handler
        .seen()
        .iter()
        .map(|command| command.position.offset)
        .collect();
    assert_eq!(offsets, [10, 11, 12]);
    assert_eq!(events.recorded().len(), 0);
    assert_eq!(source.commits(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_highest_committed_version_is_fenced_when_a_dead_letter_cannot_be_recorded() {
    // The applier answers [Ok(v1), refusal, Ok(v2)]; the first write of the dead letter fails.
    // The retry finds the third event applied already and yields no version, so the version that
    // the first attempt committed is the one to fence.
    let source = FakeSource::with(vec![Ok(vec![
        revocation(1, 10),
        revocation(2, 11),
        revocation(3, 12),
    ])]);
    let rig = rig(source, FakeHandler::refusing(vec![event_id(2)]), true);
    rig.events.failing_first(1);
    rig.store.publish(1, 70);
    rig.store.publish(2, 71);

    let Rig {
        source,
        handler,
        events,
        poller,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    assert_eq!(handler.batches(), [3, 2]);
    assert_eq!(events.recorded().len(), 1);
    assert_eq!(source.commits(), 1);
    assert_eq!(poller.calls_of("gateway-a"), vec![2]);
}

#[test]
fn the_entries_of_applied_and_skipped_events_name_the_record() {
    let (log, _guard) = LogRecorder::install();
    let position = UserEventPosition {
        topic: "user.events".to_owned(),
        partition: 2,
        offset: 7,
    };
    let occurred_at = SystemTime::UNIX_EPOCH;
    let now = occurred_at + Duration::from_secs(3);

    super::log_lag(now, occurred_at);
    super::log_dead_letter(&position, "not JSON");
    super::log_refused(&position, "unknown user");

    assert_eq!(
        entries(&log),
        [
            "INFO user event applied metric=user_events_consumer_lag_seconds seconds=3.0",
            "ERROR a user event could not be decoded and was skipped \
             operation=user_events.decode dependency=message_broker error.kind=invalid_data \
             metric=user_events_dead_letters_total topic=user.events partition=2 offset=7 \
             reason=not JSON",
            "ERROR a user event was refused and was skipped \
             operation=user_events.apply dependency=process error.kind=rejected \
             metric=user_events_dead_letters_total topic=user.events partition=2 offset=7 \
             reason=unknown user",
        ]
    );
}
