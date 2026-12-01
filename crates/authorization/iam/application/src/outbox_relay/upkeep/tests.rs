use std::sync::Arc;
use std::time::{Duration, SystemTime};

use test_support::clock::ManualClock;
use test_support::outbox_store::{Failing, FakeOutboxStore};
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::watch;

use super::{RelayCleanup, RelayInspection};
use crate::outbox_relay::{OutboxRelaySettings, TopicVerdict};

fn start() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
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
    let rig = inspection(FakeTopicInspector::unreachable());
    rig.lead.send_replace(true);
    settle().await;

    tokio::time::sleep(Duration::from_millis(2_600)).await;

    assert_eq!(rig.inspector.inspections(), 2);
    assert_eq!(rig.verdict.recent(start(), Duration::from_secs(5)), None);
    rig.stop.send_replace(true);
    rig.handle.await.unwrap();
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

    rig.handle.await.unwrap();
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
async fn a_zero_chunk_deletes_one_row_per_statement() {
    let store = Arc::new(FakeOutboxStore::new().with_stale(2));

    cleanup(&store, settings(0)).clean().await;

    assert_eq!(store.deleted_before().len(), 3);
}

#[tokio::test]
async fn a_failing_chunk_ends_the_cleanup() {
    let store = Arc::new(FakeOutboxStore::new().failing(Failing::Delete));

    cleanup(&store, settings(5)).clean().await;

    assert_eq!(store.deleted_before().len(), 0);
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
