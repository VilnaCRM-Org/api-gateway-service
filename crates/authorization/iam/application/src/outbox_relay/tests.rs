use crate::log_fixtures::entries;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    LeaderBatch, Leadership, LogEpoch, OutboxKind, OutboxRow, PolicyDigestValue, PolicyLogRecord,
    PolicyVersion, RelayEpoch, RepositoryError, SingletonLeadership as _, TopicAheadState,
    Violation,
};
use shared_domain::{BoxError, Clock as _, Uuid};
use test_support::clock::ManualClock;
use test_support::log::{LogLine, LogRecorder};
use test_support::outbox_store::{Failing, FakeOutboxStore};
use test_support::policy_log_producer::{Answer, FakePolicyLogProducer};
use test_support::singleton_leadership::{FakeSingletonLeadership, Step};
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::{Notify, watch};

use super::{
    IncompleteAcknowledgement, OutboxRelay, OutboxRelayPorts, OutboxRelaySettings, POLL_INTERVAL,
    TopicVerdict,
};
use crate::singleton_loop::{BatchOutcome, SingletonWork as _};

/// A batch that holds no transaction and reads the state of the anti-entropy task it is given.
#[derive(Debug, Default)]
struct NullBatch {
    state: TopicAheadState,
    failing_read: bool,
}

impl NullBatch {
    fn after_checks(held: bool, checks: u64) -> Self {
        Self {
            state: TopicAheadState { held, checks },
            failing_read: false,
        }
    }
}

#[async_trait::async_trait]
impl LeaderBatch for NullBatch {
    async fn record_run(&mut self, _at: SystemTime) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn write_topic_ahead(
        &mut self,
        held: bool,
        _at: SystemTime,
    ) -> Result<(), RepositoryError> {
        self.state.held = held;
        Ok(())
    }

    async fn read_topic_ahead(
        &mut self,
        _checker: &str,
    ) -> Result<TopicAheadState, RepositoryError> {
        if self.failing_read {
            return Err(RepositoryError::Unavailable("the state is down".into()));
        }
        Ok(self.state)
    }

    async fn commit(self: Box<Self>) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), RepositoryError> {
        Ok(())
    }
}

fn start() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

fn row(number: u32) -> OutboxRow {
    OutboxRow {
        id: Uuid::parse(&format!("0190f2a8-7b3c-7d4e-8f10-{number:012}")).unwrap(),
        kind: OutboxKind::State,
        topic: "iam.policy.state.v1".to_owned(),
        record_key: format!("role/{number}"),
        payload: Some("{}".to_owned()),
        policy_version: PolicyVersion::new(1).unwrap(),
        seq: Some(number),
        count: Some(number),
        digest_after: Some(PolicyDigestValue::ZERO),
        log_epoch: LogEpoch::new(0).unwrap(),
        event_type: None,
    }
}

struct Rig {
    relay: OutboxRelay,
    store: Arc<FakeOutboxStore>,
    producer: Arc<FakePolicyLogProducer>,
    inspector: Arc<FakeTopicInspector>,
    clock: Arc<ManualClock>,
    leading: watch::Receiver<bool>,
}

fn rig(
    store: FakeOutboxStore,
    producer: FakePolicyLogProducer,
    inspector: FakeTopicInspector,
    settings: OutboxRelaySettings,
) -> Rig {
    let store = Arc::new(store);
    let producer = Arc::new(producer);
    let inspector = Arc::new(inspector);
    let clock = Arc::new(ManualClock::at(start()));
    let (sender, leading) = watch::channel(false);
    let relay = OutboxRelay::new(
        OutboxRelayPorts {
            store: Arc::<FakeOutboxStore>::clone(&store),
            producer: Arc::<FakePolicyLogProducer>::clone(&producer),
            inspector: Arc::<FakeTopicInspector>::clone(&inspector),
        },
        Arc::<ManualClock>::clone(&clock),
        settings,
        Arc::new(sender),
    );
    Rig {
        relay,
        store,
        producer,
        inspector,
        clock,
        leading,
    }
}

fn simple(rows: Vec<OutboxRow>) -> Rig {
    rig(
        FakeOutboxStore::new().with_rows(rows),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    )
}

async fn run(rig: &Rig) -> Result<(), BoxError> {
    rig.relay.run(&mut NullBatch::default()).await
}

fn header<'a>(record: &'a PolicyLogRecord, name: &str) -> Option<&'a str> {
    record
        .headers
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn the_first_batch_takes_the_relay_over_and_publishes_every_row_in_order() {
    let rig = simple(vec![row(1), row(2)]);

    run(&rig).await.unwrap();

    let batches = rig.producer.batches();
    assert_eq!(batches.len(), 1);
    let keys: Vec<_> = batches[0]
        .iter()
        .map(|record| record.key.as_str())
        .collect();
    assert_eq!(keys, ["role/1", "role/2"]);
    assert_eq!(header(&batches[0][0], "iam-relay-epoch"), Some("1"));
    let published = rig.store.published();
    assert_eq!(published.len(), 2);
    assert_eq!(published[0].0.offset, 0);
    assert_eq!(published[1].0.offset, 1);
    assert_eq!(published[0].1, RelayEpoch::new(1).unwrap());
    assert_eq!(rig.store.takeovers(), 1);
    assert_eq!(rig.store.unpublished(), 0);
}

#[tokio::test]
async fn a_leader_that_still_holds_the_latest_epoch_does_not_take_over_again() {
    let rig = simple(vec![row(1)]);

    run(&rig).await.unwrap();
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 1);
    assert_eq!(rig.producer.batches().len(), 1);
}

#[tokio::test]
async fn a_replica_that_another_relay_replaced_takes_over_again_and_logs_each_takeover() {
    let rig = simple(vec![]);
    let (log, _guard) = LogRecorder::install();
    run(&rig).await.unwrap();

    rig.store.another_relay_takes_over();
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 2);
    assert_eq!(rig.store.epoch(), 3);
    let mut takeovers = entries(&log);
    takeovers.retain(|entry| entry.starts_with("INFO "));
    assert_eq!(
        takeovers,
        [
            "INFO the relay took over epoch=1",
            "INFO the relay took over epoch=3"
        ]
    );
}

#[tokio::test]
async fn a_takeover_publishes_the_current_state_again_before_the_unpublished_rows() {
    let rig = rig(
        FakeOutboxStore::new()
            .with_rows(vec![row(3)])
            .with_republish(vec![row(1), row(2)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );

    run(&rig).await.unwrap();

    let batches = rig.producer.batches();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].len(), 2);
    assert_eq!(header(&batches[0][0], "iam-relay-epoch"), Some("1"));
    assert_eq!(batches[1][0].key, "role/3");
    assert_eq!(rig.store.published().len(), 3);
}

#[tokio::test]
async fn a_large_republication_is_sent_in_batches() {
    let settings = OutboxRelaySettings {
        batch_size: 2,
        ..OutboxRelaySettings::default()
    };
    let rig = rig(
        FakeOutboxStore::new().with_republish(vec![row(1), row(2), row(3)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        settings,
    );

    run(&rig).await.unwrap();

    let sizes: Vec<_> = rig.producer.batches().iter().map(Vec::len).collect();
    assert_eq!(sizes, [2, 1]);
}

#[tokio::test]
async fn a_batch_holds_at_most_the_batch_size() {
    let settings = OutboxRelaySettings {
        batch_size: 2,
        ..OutboxRelaySettings::default()
    };
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1), row(2), row(3)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        settings,
    );

    run(&rig).await.unwrap();

    assert_eq!(rig.producer.batches()[0].len(), 2);
    assert_eq!(rig.store.unpublished(), 1);
}

#[tokio::test]
async fn a_misconfigured_topic_publishes_and_marks_nothing() {
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::failing(vec![Violation::new("partitions", "1", "2")]),
        OutboxRelaySettings::default(),
    );

    run(&rig).await.unwrap();

    assert_eq!(rig.producer.batches().len(), 0);
    assert_eq!(rig.store.published().len(), 0);
    assert_eq!(rig.store.takeovers(), 0);
    assert_eq!(rig.store.unpublished(), 1);
}

#[tokio::test]
async fn an_unreachable_cluster_fails_the_batch() {
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::unreachable(),
        OutboxRelaySettings::default(),
    );

    assert!(run(&rig).await.is_err());
    assert_eq!(rig.store.published().len(), 0);
}

#[tokio::test]
async fn the_verdict_is_trusted_for_its_time_to_live() {
    let rig = simple(vec![]);

    run(&rig).await.unwrap();
    rig.clock.advance(Duration::from_secs(4));
    run(&rig).await.unwrap();
    assert_eq!(rig.inspector.inspections(), 1);

    rig.clock.advance(Duration::from_secs(2));
    run(&rig).await.unwrap();
    assert_eq!(rig.inspector.inspections(), 2);
}

#[tokio::test]
async fn rows_stay_unpublished_while_the_broker_is_down_and_are_sent_again_afterwards() {
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1)]),
        FakePolicyLogProducer::new(&[Answer::Unavailable], Answer::Acknowledge),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );

    assert!(run(&rig).await.is_err());
    assert_eq!(rig.store.published().len(), 0);
    assert_eq!(rig.store.unpublished(), 1);

    run(&rig).await.unwrap();

    assert_eq!(rig.store.unpublished(), 0);
    assert_eq!(rig.producer.batches().len(), 2);
}

#[tokio::test]
async fn a_fenced_producer_makes_the_next_batch_take_the_relay_over_again() {
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1)]),
        FakePolicyLogProducer::new(&[Answer::Fenced], Answer::Acknowledge),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );

    assert!(run(&rig).await.is_err());
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 2);
    assert_eq!(rig.store.unpublished(), 0);
}

fn republishing(producer: FakePolicyLogProducer) -> Rig {
    rig(
        FakeOutboxStore::new()
            .with_rows(vec![row(3)])
            .with_republish(vec![row(1), row(2)]),
        producer,
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    )
}

#[tokio::test]
async fn a_takeover_whose_republication_failed_is_finished_under_the_same_epoch() {
    let rig = republishing(FakePolicyLogProducer::new(
        &[Answer::Unavailable],
        Answer::Acknowledge,
    ));

    assert!(run(&rig).await.is_err());
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 1);
    assert_eq!(rig.store.epoch(), 1);
    let batches = rig.producer.batches();
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[1].len(), 2);
    assert_eq!(header(&batches[1][0], "iam-relay-epoch"), Some("1"));
    assert_eq!(rig.store.published().len(), 3);
}

#[tokio::test]
async fn a_finished_takeover_is_not_republished_by_later_batches() {
    let rig = republishing(FakePolicyLogProducer::new(
        &[Answer::Unavailable],
        Answer::Acknowledge,
    ));
    assert!(run(&rig).await.is_err());
    run(&rig).await.unwrap();

    run(&rig).await.unwrap();

    assert_eq!(rig.producer.batches().len(), 3);
    assert_eq!(rig.store.takeovers(), 1);
}

#[tokio::test]
async fn an_unfinished_takeover_is_started_again_when_another_relay_took_over_since() {
    let rig = republishing(FakePolicyLogProducer::new(
        &[Answer::Unavailable],
        Answer::Acknowledge,
    ));
    assert!(run(&rig).await.is_err());

    rig.store.another_relay_takes_over();
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 2);
    assert_eq!(rig.store.epoch(), 3);
    let batches = rig.producer.batches();
    assert_eq!(header(&batches[1][0], "iam-relay-epoch"), Some("3"));
}

#[tokio::test]
async fn a_republication_fenced_by_an_older_session_of_this_replica_keeps_its_epoch() {
    let rig = republishing(FakePolicyLogProducer::new(
        &[Answer::Fenced],
        Answer::Acknowledge,
    ));

    assert!(run(&rig).await.is_err());
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 1);
    assert_eq!(rig.store.epoch(), 1);
}

#[tokio::test]
async fn a_republication_fenced_by_a_relay_that_took_over_starts_a_new_takeover() {
    let rig = republishing(FakePolicyLogProducer::new(
        &[Answer::Fenced],
        Answer::Acknowledge,
    ));
    assert!(run(&rig).await.is_err());

    rig.store.another_relay_takes_over();
    run(&rig).await.unwrap();

    assert_eq!(rig.store.takeovers(), 2);
    assert_eq!(rig.store.epoch(), 3);
}

#[tokio::test]
async fn an_incomplete_acknowledgement_marks_nothing() {
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1), row(2)]),
        FakePolicyLogProducer::new(&[], Answer::Short),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );

    let error = run(&rig).await.unwrap_err();

    assert_eq!(
        error.downcast_ref::<IncompleteAcknowledgement>(),
        Some(&IncompleteAcknowledgement {
            sent: 2,
            acknowledged: 1
        })
    );
    assert_eq!(rig.store.published().len(), 0);
}

#[tokio::test]
async fn a_failing_store_fails_the_batch() {
    for failing in [
        Failing::Claim,
        Failing::Epoch,
        Failing::Takeover,
        Failing::Mark,
    ] {
        let rig = rig(
            FakeOutboxStore::new()
                .with_rows(vec![row(1)])
                .failing(failing),
            FakePolicyLogProducer::acknowledging(),
            FakeTopicInspector::passing(),
            OutboxRelaySettings::default(),
        );

        assert!(run(&rig).await.is_err());
    }
}

#[tokio::test]
async fn a_batch_deletes_no_published_row() {
    let rig = simple(vec![row(1)]);

    run(&rig).await.unwrap();

    assert_eq!(rig.store.deleted_before().len(), 0);
}

#[tokio::test]
async fn a_verdict_renewed_outside_the_batches_is_trusted_by_them() {
    let rig = simple(vec![]);
    let verdict = Arc::new(TopicVerdict::default());
    let relay = rig.relay.with_verdict(Arc::clone(&verdict));
    verdict.record(start(), true);

    relay.run(&mut NullBatch::default()).await.unwrap();
    rig.clock.advance(Duration::from_secs(4));
    verdict.record(rig.clock.now(), true);
    rig.clock.advance(Duration::from_secs(4));
    relay.run(&mut NullBatch::default()).await.unwrap();

    assert_eq!(rig.inspector.inspections(), 0);
}

#[tokio::test]
async fn the_listener_is_told_whether_this_replica_leads() {
    let rig = simple(vec![]);
    assert!(!*rig.leading.borrow());

    run(&rig).await.unwrap();
    assert!(*rig.leading.borrow());

    rig.relay.on_follower().await;
    assert!(!*rig.leading.borrow());
}

#[tokio::test]
async fn the_loop_polls_every_hundred_milliseconds_under_the_lock_of_the_relay() {
    let rig = simple(vec![row(1)]);
    let leadership = Arc::new(FakeSingletonLeadership::new(&[], Step::Lead));

    let singleton = rig.relay.into_loop(
        leadership,
        Arc::new(ManualClock::at(start())),
        Arc::new(Notify::new()),
    );
    let outcome = singleton.run_batch().await;

    assert_eq!(singleton.name(), "outbox-relay");
    assert_eq!(singleton.interval().get(), POLL_INTERVAL);
    assert_eq!(outcome, BatchOutcome::Committed);
    assert_eq!(rig.store.unpublished(), 0);
}

#[test]
fn the_incomplete_acknowledgement_names_both_counts() {
    let error = IncompleteAcknowledgement {
        sent: 3,
        acknowledged: 1,
    };

    assert_eq!(
        error.to_string(),
        "the producer acknowledged 1 of 3 records"
    );
}

fn held_rig() -> (Rig, Arc<crate::anti_entropy::TopicAheadHold>) {
    held_rig_of(vec![row(1)], OutboxRelaySettings::default())
}

fn held_rig_of(
    rows: Vec<OutboxRow>,
    settings: OutboxRelaySettings,
) -> (Rig, Arc<crate::anti_entropy::TopicAheadHold>) {
    let mut rig = rig(
        FakeOutboxStore::new().with_rows(rows),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        settings,
    );
    let hold = Arc::new(crate::anti_entropy::TopicAheadHold::new());
    rig.relay = rig.relay.with_hold(Arc::clone(&hold));
    (rig, hold)
}

async fn run_after(rig: &Rig, held: bool, checks: u64) -> Result<(), BoxError> {
    rig.relay
        .run(&mut NullBatch::after_checks(held, checks))
        .await
}

#[tokio::test]
async fn a_relay_publishes_nothing_while_the_topic_is_ahead_and_resumes_when_it_is_not() {
    let (rig, hold) = held_rig();
    hold.set(true);

    run_after(&rig, false, 1).await.unwrap();

    assert_eq!(rig.producer.batches().len(), 0);
    assert_eq!(rig.store.published().len(), 0);
    assert!(*rig.leading.borrow());

    hold.set(false);
    run_after(&rig, false, 2).await.unwrap();

    assert_eq!(rig.store.published().len(), 1);
}

#[tokio::test]
async fn a_hold_written_by_another_replica_holds_the_relay_back() {
    let (rig, hold) = held_rig();
    assert!(!hold.is_set());

    run_after(&rig, true, 5).await.unwrap();
    run_after(&rig, true, 6).await.unwrap();

    assert_eq!(rig.store.published().len(), 0);

    run_after(&rig, false, 7).await.unwrap();

    assert_eq!(rig.store.published().len(), 1);
}

#[tokio::test]
async fn a_leader_publishes_nothing_until_a_check_completed_since_it_took_leadership() {
    let (rig, _hold) = held_rig();

    run_after(&rig, false, 3).await.unwrap();
    run_after(&rig, false, 3).await.unwrap();
    assert_eq!(rig.store.published().len(), 0);
    assert_eq!(rig.producer.batches().len(), 0);

    run_after(&rig, false, 4).await.unwrap();

    assert_eq!(rig.store.published().len(), 1);
}

#[tokio::test]
async fn losing_leadership_starts_the_wait_for_a_check_again() {
    let (rig, _hold) = held_rig_of(
        vec![row(1), row(2)],
        OutboxRelaySettings {
            batch_size: 1,
            ..OutboxRelaySettings::default()
        },
    );
    run_after(&rig, false, 3).await.unwrap();
    run_after(&rig, false, 4).await.unwrap();
    assert_eq!(rig.store.published().len(), 1);

    rig.relay.on_follower().await;
    run_after(&rig, false, 4).await.unwrap();
    assert_eq!(rig.store.published().len(), 1);
    run_after(&rig, false, 5).await.unwrap();

    assert_eq!(rig.store.published().len(), 2);
}

#[tokio::test]
async fn a_relay_that_cannot_read_the_shared_state_publishes_nothing() {
    let (rig, _hold) = held_rig();
    let mut batch = NullBatch {
        failing_read: true,
        ..NullBatch::default()
    };

    let outcome = rig.relay.run(&mut batch).await;

    assert!(outcome.is_err());
    assert_eq!(rig.store.published().len(), 0);
}

#[tokio::test]
async fn the_checker_and_the_relay_of_different_replicas_share_the_hold() {
    use crate::anti_entropy::{AntiEntropyChecker, AntiEntropyCounters, AntiEntropyPorts};
    use test_support::anti_entropy::{
        FakeAntiEntropyStore, FakePolicyLogTail, HashDigest, TextHeadCodec, head_record,
    };
    use test_support::task_state::FakeTaskStateRepository;

    // The topic holds version 5 and PostgreSQL version 3: the topic is ahead.
    let checker = AntiEntropyChecker::new(
        AntiEntropyPorts {
            store: Arc::new(FakeAntiEntropyStore::at(3, PolicyDigestValue::ZERO)),
            tail: Arc::new(FakePolicyLogTail::with(vec![head_record(
                0,
                5,
                PolicyDigestValue::ZERO,
                1,
            )])),
            task_states: Arc::new(FakeTaskStateRepository::new()),
            codec: Arc::new(TextHeadCodec),
            digest: Arc::new(HashDigest),
        },
        Arc::new(ManualClock::at(start())),
        crate::anti_entropy::AntiEntropySettings::default(),
        Arc::new(AntiEntropyCounters::new()),
        Arc::new(crate::anti_entropy::TopicAheadHold::new()),
    );
    let (rig, _own_hold) = held_rig();
    let leadership = FakeSingletonLeadership::leading();

    // The relay of another replica leads first: no check completed yet.
    let Leadership::Leader(mut relay_batch) = leadership.begin(&OutboxRelay::TASK).await.unwrap()
    else {
        panic!("the relay leads");
    };
    rig.relay.run(relay_batch.as_mut()).await.unwrap();
    // The checker finds the topic ahead and commits its batch.
    let Leadership::Leader(mut checker_batch) =
        leadership.begin(&AntiEntropyChecker::TASK).await.unwrap()
    else {
        panic!("the checker leads");
    };
    checker.run(checker_batch.as_mut()).await.unwrap();
    checker_batch.record_run(start()).await.unwrap();

    rig.relay.run(relay_batch.as_mut()).await.unwrap();

    assert!(leadership.topic_ahead().held);
    assert_eq!(leadership.topic_ahead().checks, 1);
    assert_eq!(rig.store.published().len(), 0);
}

fn metric_lines(recorder: &LogRecorder, metric: &str) -> Vec<LogLine> {
    recorder
        .lines()
        .into_iter()
        .filter(|line| line.field("metric") == Some(metric))
        .collect()
}

fn seconds_before_start(seconds: u64) -> SystemTime {
    start().checked_sub(Duration::from_secs(seconds)).unwrap()
}

#[tokio::test]
async fn the_relay_reports_how_long_the_oldest_unpublished_row_has_waited() {
    let rig = rig(
        FakeOutboxStore::new()
            .with_rows(vec![row(1)])
            .with_oldest_unpublished(seconds_before_start(90)),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    let lines = metric_lines(&recorder, "outbox_oldest_unpublished_seconds");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].field("seconds"), Some("90.0"));
    assert_eq!(lines[0].target, "metrics");
}

#[tokio::test]
async fn an_outbox_without_a_waiting_row_reports_zero() {
    let rig = simple(vec![]);
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    let lines = metric_lines(&recorder, "outbox_oldest_unpublished_seconds");
    assert_eq!(lines[0].field("seconds"), Some("0.0"));
}

#[tokio::test]
async fn a_clock_that_stepped_back_reports_zero() {
    let rig = rig(
        FakeOutboxStore::new()
            .with_oldest_unpublished(start().checked_add(Duration::from_secs(5)).unwrap()),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    let lines = metric_lines(&recorder, "outbox_oldest_unpublished_seconds");
    assert_eq!(lines[0].field("seconds"), Some("0.0"));
}

#[tokio::test]
async fn the_age_of_the_oldest_row_is_read_at_most_once_per_interval() {
    let rig = simple(vec![]);
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    rig.clock.advance(Duration::from_millis(999));
    run(&rig).await.unwrap();
    rig.clock.advance(Duration::from_millis(1));
    run(&rig).await.unwrap();
    drop(guard);

    assert_eq!(
        metric_lines(&recorder, "outbox_oldest_unpublished_seconds").len(),
        2
    );
}

#[tokio::test]
async fn an_unreadable_backlog_is_logged_and_the_rows_are_still_published() {
    let rig = rig(
        FakeOutboxStore::new()
            .with_rows(vec![row(1)])
            .failing(Failing::Oldest),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    assert_eq!(rig.store.unpublished(), 0);
    assert_eq!(
        metric_lines(&recorder, "outbox_oldest_unpublished_seconds"),
        Vec::new()
    );
    assert!(
        recorder
            .lines()
            .iter()
            .any(|line| line.message
                == "the age of the oldest unpublished outbox row cannot be read")
    );
}

#[tokio::test]
async fn the_relay_reports_the_highest_offset_of_a_published_batch() {
    let rig = simple(vec![row(1), row(2), row(3)]);
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    let lines = metric_lines(&recorder, "relay_published_offset");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].field("offset"), Some("2"));
    assert_eq!(lines[0].target, "metrics");
}

#[tokio::test]
async fn a_batch_that_published_nothing_reports_no_offset() {
    let rig = simple(vec![]);
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    assert_eq!(
        metric_lines(&recorder, "relay_published_offset"),
        Vec::new()
    );
}

fn requesting_rig() -> (Rig, Arc<crate::anti_entropy::CheckRequest>) {
    let mut rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::passing(),
        OutboxRelaySettings::default(),
    );
    let hold = Arc::new(crate::anti_entropy::TopicAheadHold::new());
    let request = Arc::new(crate::anti_entropy::CheckRequest::new());
    rig.relay = rig
        .relay
        .with_hold(hold)
        .with_check_request(Arc::clone(&request));
    (rig, request)
}

#[tokio::test]
async fn taking_leadership_asks_the_anti_entropy_task_for_a_check_at_once() {
    let (rig, request) = requesting_rig();
    assert!(!request.is_pending());

    run_after(&rig, false, 3).await.unwrap();

    assert!(request.is_pending());
    assert_eq!(rig.store.published().len(), 0);
}

#[tokio::test]
async fn the_request_is_filed_once_per_leadership_and_again_after_a_takeover() {
    let (rig, request) = requesting_rig();
    run_after(&rig, false, 3).await.unwrap();
    assert!(request.take());

    run_after(&rig, false, 3).await.unwrap();
    assert!(!request.is_pending());

    rig.relay.on_follower().await;
    run_after(&rig, false, 4).await.unwrap();
    assert!(request.is_pending());
}

#[tokio::test]
async fn a_relay_without_a_request_still_waits_for_a_check() {
    let (rig, _hold) = held_rig();

    run_after(&rig, false, 3).await.unwrap();

    assert_eq!(rig.store.published().len(), 0);
}

#[tokio::test]
async fn a_write_committed_right_after_the_takeover_is_published_once_the_requested_check_ran() {
    use crate::anti_entropy::{
        AntiEntropyChecker, AntiEntropyCounters, AntiEntropyPorts, AntiEntropySettings,
    };
    use iam_domain::TaskState;
    use test_support::anti_entropy::{
        FakeAntiEntropyStore, FakePolicyLogTail, HashDigest, TextHeadCodec,
    };
    use test_support::task_state::FakeTaskStateRepository;

    // A check ran a moment ago, so the head interval would hold the next one back for 5 seconds.
    let hold = Arc::new(crate::anti_entropy::TopicAheadHold::new());
    let request = Arc::new(crate::anti_entropy::CheckRequest::new());
    let clock = Arc::new(ManualClock::at(start()));
    let checker = AntiEntropyChecker::new(
        AntiEntropyPorts {
            store: Arc::new(FakeAntiEntropyStore::at(0, PolicyDigestValue::ZERO)),
            tail: Arc::new(FakePolicyLogTail::with(Vec::new())),
            task_states: Arc::new(FakeTaskStateRepository::new().with_state(
                AntiEntropyChecker::TASK.name(),
                TaskState {
                    last_run_at: start(),
                    run_count: 1,
                },
            )),
            codec: Arc::new(TextHeadCodec),
            digest: Arc::new(HashDigest),
        },
        Arc::<ManualClock>::clone(&clock),
        AntiEntropySettings::default(),
        Arc::new(AntiEntropyCounters::new()),
        Arc::clone(&hold),
    )
    .with_request(Arc::clone(&request));
    let (mut rig, _unused) = requesting_rig();
    rig.relay = OutboxRelay::new(
        OutboxRelayPorts {
            store: Arc::<FakeOutboxStore>::clone(&rig.store),
            producer: Arc::<FakePolicyLogProducer>::clone(&rig.producer),
            inspector: Arc::<FakeTopicInspector>::clone(&rig.inspector),
        },
        Arc::<ManualClock>::clone(&clock),
        OutboxRelaySettings::default(),
        Arc::new(watch::channel(false).0),
    )
    .with_hold(hold)
    .with_check_request(Arc::clone(&request));
    let leadership = FakeSingletonLeadership::leading();
    let Leadership::Leader(mut relay_batch) = leadership.begin(&OutboxRelay::TASK).await.unwrap()
    else {
        panic!("the relay leads");
    };

    // The replica takes the lease; a write was committed right after.
    rig.relay.run(relay_batch.as_mut()).await.unwrap();
    assert_eq!(rig.store.published().len(), 0);
    clock.advance(Duration::from_millis(1));
    assert!(checker.is_due(clock.now()).await.unwrap());

    // The check runs at once, a millisecond later, not after the head interval.
    let Leadership::Leader(mut checker_batch) =
        leadership.begin(&AntiEntropyChecker::TASK).await.unwrap()
    else {
        panic!("the checker leads");
    };
    checker.run(checker_batch.as_mut()).await.unwrap();
    checker_batch.record_run(clock.now()).await.unwrap();
    checker_batch.commit().await.unwrap();
    rig.relay.run(relay_batch.as_mut()).await.unwrap();

    assert_eq!(rig.store.published().len(), 1);
    assert_eq!(
        clock.now(),
        start().checked_add(Duration::from_millis(1)).unwrap()
    );
}

#[test]
fn a_verdict_exactly_as_old_as_its_time_to_live_is_no_longer_trusted() {
    let verdict = TopicVerdict::default();
    let ttl = Duration::from_secs(5);
    verdict.record(start(), true);

    let just_before = start()
        .checked_add(ttl)
        .unwrap()
        .checked_sub(Duration::from_nanos(1))
        .unwrap();
    assert_eq!(verdict.recent(just_before, ttl), Some(true));
    assert_eq!(verdict.recent(start().checked_add(ttl).unwrap(), ttl), None);
}

#[tokio::test]
async fn a_batch_at_the_end_of_the_time_to_live_asks_the_cluster_again() {
    let rig = simple(vec![]);

    run(&rig).await.unwrap();
    rig.clock.advance(Duration::from_secs(5));
    run(&rig).await.unwrap();

    assert_eq!(rig.inspector.inspections(), 2);
}

const MISCONFIGURED: &str = "the Kafka topics are misconfigured: nothing is published";

#[tokio::test]
async fn a_misconfigured_topic_is_logged_as_an_error_with_its_violations() {
    let rig = rig(
        FakeOutboxStore::new().with_rows(vec![row(1)]),
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::failing(vec![Violation::new("partitions", "1", "2")]),
        OutboxRelaySettings::default(),
    );
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    let lines: Vec<LogLine> = recorder
        .lines()
        .into_iter()
        .filter(|line| line.message == MISCONFIGURED)
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, tracing::Level::ERROR);
    assert!(
        lines[0]
            .field("violations")
            .is_some_and(|violations| violations.contains("partitions is 2 but must be 1"))
    );
}

#[tokio::test]
async fn a_passing_inspection_logs_no_misconfiguration() {
    let rig = simple(vec![row(1)]);
    let (recorder, guard) = LogRecorder::install();

    run(&rig).await.unwrap();
    drop(guard);

    assert_eq!(rig.inspector.inspections(), 1);
    assert!(
        recorder
            .lines()
            .iter()
            .all(|line| line.message != MISCONFIGURED)
    );
}

#[test]
fn the_entries_of_a_relay_that_publishes_nothing_say_why() {
    let (log, _guard) = LogRecorder::install();

    super::log_misconfiguration("one partition");
    super::log_held_back();
    super::log_oldest_unpublished(2.5);
    super::log_published_offset(&[]);

    assert_eq!(
        entries(&log),
        [
            "ERROR the Kafka topics are misconfigured: nothing is published \
             operation=kafka.check_topics dependency=message_broker error.kind=configuration \
             violations=one partition",
            "WARN the state topic is ahead of PostgreSQL, or no anti-entropy check has completed \
             since this replica took leadership: nothing is published",
            "DEBUG metrics metric=outbox_oldest_unpublished_seconds seconds=2.5",
        ]
    );
}
