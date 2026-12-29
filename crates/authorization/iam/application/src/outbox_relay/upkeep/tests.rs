use std::sync::Arc;
use std::time::{Duration, SystemTime};

use test_support::clock::ManualClock;
use test_support::log::{LogLine, LogRecorder};
use test_support::outbox_store::{Failing, FakeOutboxStore};
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::watch;
use tracing::Level;

use super::{RelayCleanup, RelayInspection, leads_unless_stopped, pause};
use crate::outbox_relay::{OutboxRelaySettings, TopicVerdict};

fn start() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

/// The longest a loop of this module may take to end, in the paused time of a test: a loop that
/// never ends fails the test at this bound instead of hanging it.
const BOUND: Duration = Duration::from_secs(3_600);

/// The lines recorded with `message`.
fn logged(recorder: &LogRecorder, message: &str) -> Vec<LogLine> {
    recorder
        .lines()
        .into_iter()
        .filter(|line| line.message == message)
        .collect()
}

/// Lets the spawned tasks run until they wait again.
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

struct Inspection {
    inspector: Arc<FakeTopicInspector>,
    verdict: Arc<TopicVerdict>,
    lead: watch::Sender<bool>,
    stop: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}

fn inspection(inspector: FakeTopicInspector) -> Inspection {
    let inspector = Arc::new(inspector);
    let verdict = Arc::new(TopicVerdict::default());
    let (lead, leading) = watch::channel(false);
    let (stop, stopping) = watch::channel(false);
    let task = RelayInspection::new(
        Arc::<FakeTopicInspector>::clone(&inspector),
        Arc::new(ManualClock::at(start())),
        Arc::clone(&verdict),
        &OutboxRelaySettings::default(),
        leading,
    );
    let handle = tokio::spawn(task.run(stopping));
    Inspection {
        inspector,
        verdict,
        lead,
        stop,
        handle,
    }
}

#[tokio::test(start_paused = true)]
async fn the_inspection_waits_for_leadership_and_renews_the_verdict_every_half_of_its_ttl() {
    let rig = inspection(FakeTopicInspector::passing());
    settle().await;
    assert_eq!(rig.inspector.inspections(), 0);

    rig.lead.send_replace(true);
    settle().await;
    assert_eq!(rig.inspector.inspections(), 1);
    assert_eq!(
        rig.verdict.recent(start(), Duration::from_secs(5)),
        Some(true)
    );

    tokio::time::sleep(Duration::from_millis(2_600)).await;
    assert_eq!(rig.inspector.inspections(), 2);

    rig.stop.send_replace(true);
    rig.handle.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_failed_inspection_is_logged_and_tried_again() {
    let (recorder, _guard) = LogRecorder::install();
    let rig = inspection(FakeTopicInspector::unreachable());
    rig.lead.send_replace(true);
    settle().await;
    assert_eq!(rig.inspector.inspections(), 1);

    tokio::time::sleep(Duration::from_millis(2_600)).await;

    assert_eq!(rig.inspector.inspections(), 2);
    assert_eq!(rig.verdict.recent(start(), Duration::from_secs(5)), None);
    rig.stop.send_replace(true);
    rig.handle.await.unwrap();
    let failed = logged(&recorder, "the Kafka topics could not be inspected");
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0].level, Level::WARN);
    assert_eq!(
        failed[0].field("error"),
        Some("the Kafka cluster is unavailable: in-memory cluster outage")
    );
}

#[tokio::test(start_paused = true)]
async fn the_inspection_ends_when_the_service_stops_while_it_follows() {
    let rig = inspection(FakeTopicInspector::passing());
    settle().await;

    rig.stop.send_replace(true);

    rig.handle.await.unwrap();
    assert_eq!(rig.inspector.inspections(), 0);
}

#[tokio::test(start_paused = true)]
async fn the_inspection_ends_when_the_leadership_flag_is_gone() {
    let rig = inspection(FakeTopicInspector::passing());
    drop(rig.lead);

    let ended = tokio::time::timeout(BOUND, rig.handle).await;

    assert!(ended.is_ok(), "the inspection never ended");
    assert_eq!(rig.inspector.inspections(), 0);
    drop(rig.stop);
}

#[tokio::test]
async fn the_inspection_does_not_start_when_the_service_is_stopping_already() {
    let (_lead, leading) = watch::channel(true);
    let (_stop, stopping) = watch::channel(true);
    let inspector = Arc::new(FakeTopicInspector::passing());
    let task = RelayInspection::new(
        Arc::<FakeTopicInspector>::clone(&inspector),
        Arc::new(ManualClock::at(start())),
        Arc::new(TopicVerdict::default()),
        &OutboxRelaySettings::default(),
        leading,
    );

    task.run(stopping).await;

    assert_eq!(inspector.inspections(), 0);
}

fn settings(chunk: u32) -> OutboxRelaySettings {
    OutboxRelaySettings {
        cleanup_chunk: chunk,
        ..OutboxRelaySettings::default()
    }
}

fn cleanup(store: &Arc<FakeOutboxStore>, settings: OutboxRelaySettings) -> RelayCleanup {
    RelayCleanup::new(
        Arc::<FakeOutboxStore>::clone(store),
        Arc::new(ManualClock::at(start())),
        settings,
        watch::channel(true).1,
    )
}

#[tokio::test]
async fn the_cleanup_deletes_in_chunks_until_a_chunk_is_not_full() {
    let store = Arc::new(FakeOutboxStore::new().with_stale(12));

    cleanup(&store, settings(5)).clean().await;

    assert_eq!(store.stale(), 0);
    assert_eq!(
        store.deleted_before(),
        [start() - Duration::from_hours(168); 3]
    );
}

#[tokio::test]
async fn a_cleanup_with_nothing_to_delete_runs_one_statement() {
    let store = Arc::new(FakeOutboxStore::new());

    cleanup(&store, settings(5)).clean().await;

    assert_eq!(store.deleted_before().len(), 1);
}

#[tokio::test]
async fn a_zero_chunk_deletes_one_row_per_statement() {
    let store = Arc::new(FakeOutboxStore::new().with_stale(2));

    cleanup(&store, settings(0)).clean().await;

    assert_eq!(store.deleted_before().len(), 3);
}

#[tokio::test]
async fn a_failing_chunk_ends_the_cleanup() {
    let store = Arc::new(FakeOutboxStore::new().failing(Failing::Delete));
    let (recorder, _guard) = LogRecorder::install();

    cleanup(&store, settings(5)).clean().await;

    assert_eq!(store.deleted_before().len(), 0);
    let failed = logged(&recorder, "published outbox rows could not be deleted");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].level, Level::WARN);
    assert!(failed[0].field("error").is_some());
    let deleted = logged(&recorder, "published outbox rows deleted");
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].field("count"), Some("0"));
}

#[tokio::test]
async fn a_cleanup_logs_how_many_rows_it_deleted() {
    let store = Arc::new(FakeOutboxStore::new().with_stale(12));
    let (recorder, _guard) = LogRecorder::install();

    cleanup(&store, settings(5)).clean().await;

    let deleted = logged(&recorder, "published outbox rows deleted");
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].level, Level::DEBUG);
    assert_eq!(deleted[0].field("count"), Some("12"));
    assert_eq!(
        logged(&recorder, "published outbox rows could not be deleted"),
        Vec::<LogLine>::new()
    );
}

#[tokio::test]
async fn a_retention_beyond_what_the_clock_can_reach_back_deletes_nothing() {
    let store = Arc::new(FakeOutboxStore::new().with_stale(3));
    let settings = OutboxRelaySettings {
        retention: Duration::MAX,
        ..OutboxRelaySettings::default()
    };

    cleanup(&store, settings).clean().await;

    assert_eq!(store.stale(), 3);
}

#[tokio::test(start_paused = true)]
async fn the_cleanup_runs_once_per_period_while_this_replica_leads() {
    let store = Arc::new(FakeOutboxStore::new());
    let (lead, leading) = watch::channel(false);
    let (stop, stopping) = watch::channel(false);
    let task = RelayCleanup::new(
        Arc::<FakeOutboxStore>::clone(&store),
        Arc::new(ManualClock::at(start())),
        OutboxRelaySettings::default(),
        leading,
    );
    let handle = tokio::spawn(task.run(stopping));
    settle().await;
    assert_eq!(store.deleted_before().len(), 0);

    lead.send_replace(true);
    settle().await;
    assert_eq!(store.deleted_before().len(), 1);
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert_eq!(store.deleted_before().len(), 2);

    stop.send_replace(true);
    handle.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_wait_for_leadership_ends_true_once_this_replica_leads() {
    let (lead, mut leading) = watch::channel(false);
    let (_stop, mut stopping) = watch::channel(false);
    lead.send_replace(true);

    let outcome =
        tokio::time::timeout(BOUND, leads_unless_stopped(&mut leading, &mut stopping)).await;

    assert_eq!(outcome, Ok(true));
}

#[tokio::test(start_paused = true)]
async fn the_wait_for_leadership_ends_false_when_the_leadership_flag_is_gone() {
    let (lead, mut leading) = watch::channel(false);
    let (_stop, mut stopping) = watch::channel(false);
    drop(lead);

    let outcome =
        tokio::time::timeout(BOUND, leads_unless_stopped(&mut leading, &mut stopping)).await;

    assert_eq!(outcome, Ok(false));
}

#[tokio::test(start_paused = true)]
async fn the_wait_for_leadership_ends_false_when_the_service_stops_first() {
    let (_lead, mut leading) = watch::channel(false);
    let (stop, mut stopping) = watch::channel(false);
    stop.send_replace(true);

    let outcome =
        tokio::time::timeout(BOUND, leads_unless_stopped(&mut leading, &mut stopping)).await;

    assert_eq!(outcome, Ok(false));
}

#[tokio::test(start_paused = true)]
async fn the_wait_for_leadership_ends_false_when_stopping_although_this_replica_leads() {
    let (_lead, mut leading) = watch::channel(true);
    let (_stop, mut stopping) = watch::channel(true);

    let outcome =
        tokio::time::timeout(BOUND, leads_unless_stopped(&mut leading, &mut stopping)).await;

    assert_eq!(outcome, Ok(false));
}

#[tokio::test(start_paused = true)]
async fn a_pause_ends_true_after_its_period() {
    let (_stop, mut stopping) = watch::channel(false);
    let before = tokio::time::Instant::now();

    let paused = pause(Duration::from_secs(60), &mut stopping).await;

    assert!(paused);
    assert_eq!(before.elapsed(), Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn a_pause_ends_false_at_once_when_the_service_stops() {
    let (stop, mut stopping) = watch::channel(false);
    stop.send_replace(true);
    let before = tokio::time::Instant::now();

    let paused = pause(Duration::from_secs(60), &mut stopping).await;

    assert!(!paused);
    assert_eq!(before.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn a_cleanup_ends_within_the_bound_once_the_service_stops() {
    let store = Arc::new(FakeOutboxStore::new());
    let (_lead, leading) = watch::channel(true);
    let (stop, stopping) = watch::channel(false);
    let task = RelayCleanup::new(
        Arc::<FakeOutboxStore>::clone(&store),
        Arc::new(ManualClock::at(start())),
        OutboxRelaySettings::default(),
        leading,
    );
    let handle = tokio::spawn(task.run(stopping));
    settle().await;
    assert_eq!(store.deleted_before().len(), 1);

    stop.send_replace(true);

    let ended = tokio::time::timeout(BOUND, handle).await;
    assert!(ended.is_ok(), "the cleanup never ended");
    assert_eq!(store.deleted_before().len(), 1);
}
