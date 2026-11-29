use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use iam_domain::{
    ActorRef, AuditTarget, ChangeId, ChangeReceipt, ChangeReceiptRepository, ContainerState,
    EntityVersion, GatewayPod, GlobalTokenCutoff, InboundEvent, InboundOutcome, PolicyVersion,
    RepositoryError, RevocationRepository, SessionId, SessionRevocation, SessionRevocationId,
    SessionRevocationSearch, UserEventPosition, UserEventRecord, UserEventSource,
    UserEventSourceError, UserRevocationEvent, UserRevocationKind, UserTokenCutoff,
};
use shared_domain::{Command as _, CommandHandler, Uuid};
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
use crate::command::apply_user_revocation_event::ApplyUserRevocationEventCommand;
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

/// A handler that applies events in memory: it records each command and leaves the receipt of the
/// policy version it counts up; an event id it has seen leaves none.
#[derive(Debug, Default)]
struct FakeHandler {
    state: Mutex<HandlerState>,
}

#[derive(Debug, Default)]
struct HandlerState {
    seen: Vec<ApplyUserRevocationEventCommand>,
    receipts: HashMap<ChangeId, ChangeReceipt>,
    failures_left: usize,
    refused: Vec<Uuid>,
    version: i64,
}

impl FakeHandler {
    fn failing_first(times: usize) -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().failures_left = times;
        handler
    }

    fn refusing(event_ids: Vec<Uuid>) -> Arc<Self> {
        let handler = Arc::new(Self::default());
        handler.state().refused = event_ids;
        handler
    }

    fn state(&self) -> std::sync::MutexGuard<'_, HandlerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seen(&self) -> Vec<ApplyUserRevocationEventCommand> {
        self.state().seen.clone()
    }
}

#[async_trait]
impl CommandHandler<ApplyUserRevocationEventCommand> for FakeHandler {
    async fn handle(&self, command: ApplyUserRevocationEventCommand) -> Result<(), IamError> {
        let mut state = self.state();
        state.seen.push(command.clone());
        if state.failures_left > 0 {
            state.failures_left = state.failures_left.saturating_sub(1);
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
        if !again {
            state.version = state.version.saturating_add(1);
            let receipt = ChangeReceipt::new(
                command.change_id,
                ActorRef::User(user()),
                AuditTarget::new("session_revocation", USER).unwrap(),
                EntityVersion::INITIAL,
                Some(PolicyVersion::new(state.version).unwrap()),
            );
            state.receipts.insert(command.change_id, receipt);
        }
        drop(state);
        Ok(())
    }
}

#[async_trait]
impl ChangeReceiptRepository for FakeHandler {
    async fn find(&self, change_id: ChangeId) -> Result<ChangeReceipt, RepositoryError> {
        self.state()
            .receipts
            .get(&change_id)
            .cloned()
            .ok_or(RepositoryError::NotFound)
    }
}

/// A revocation repository that records the events it was asked to record.
#[derive(Debug, Default)]
struct RecordedEvents(Mutex<Vec<InboundEvent>>);

impl RecordedEvents {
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

/// What a rig takes from its default: a store that fails, a lister that fails, receipts that
/// cannot be read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    Store,
    Lister,
    Receipts,
}

/// A receipt repository that never answers with a receipt or a missing one.
#[derive(Debug)]
struct UnreadableReceipts;

#[async_trait]
impl ChangeReceiptRepository for UnreadableReceipts {
    async fn find(&self, _change_id: ChangeId) -> Result<ChangeReceipt, RepositoryError> {
        Err(RepositoryError::Unavailable("the receipts are away".into()))
    }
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
    let receipts: Arc<dyn ChangeReceiptRepository> = if fault == Fault::Receipts {
        Arc::new(UnreadableReceipts)
    } else {
        Arc::<FakeHandler>::clone(&handler)
    };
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
            handler: Arc::<FakeHandler>::clone(&handler),
            revocations: Arc::<RecordedEvents>::clone(&events),
            receipts,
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
async fn a_record_that_fails_is_tried_again_and_nothing_is_committed_before_it_is_applied() {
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
    assert!(super::is_deterministic(&IamError::Forbidden));
    assert!(super::is_deterministic(&IamError::Internal("x".into())));
    assert!(!super::is_deterministic(&IamError::Conflict));
    assert!(!super::is_deterministic(&IamError::Storage("x".into())));
    assert!(!super::is_deterministic(&std::io::Error::other("x")));
}

#[test]
fn a_refusal_of_the_database_is_dead_lettered_and_an_unavailable_database_is_retried() {
    let refused = IamError::from(RepositoryError::Refused("check violation".into()));
    let unavailable = IamError::from(RepositoryError::Unavailable("pool timed out".into()));

    assert!(super::is_deterministic(&refused));
    assert!(!super::is_deterministic(&unavailable));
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
async fn a_failed_poll_is_polled_again_after_the_pause() {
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
}

#[tokio::test(start_paused = true)]
async fn a_failed_commit_does_not_stop_the_consumer() {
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
async fn a_receipt_that_cannot_be_read_costs_the_fence_and_is_logged() {
    let (logs, _guard) = LogRecorder::install();
    let source = FakeSource::with(vec![Ok(vec![revocation(1, 10)])]);
    let rig = rig_with(
        source,
        Arc::new(FakeHandler::default()),
        true,
        Fault::Receipts,
    );
    rig.store.publish(1, 70);

    let Rig {
        source,
        poller,
        consumer,
        ..
    } = rig;
    run_for(consumer, Duration::from_secs(1)).await;

    assert_eq!(source.commits(), 1);
    assert_eq!(poller.calls_of("gateway-a"), Vec::<i64>::new());
    assert!(logs.lines().iter().any(|line| {
        line.level == tracing::Level::WARN && line.message.contains("receipt of an applied")
    }));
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
