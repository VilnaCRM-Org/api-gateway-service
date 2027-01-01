use std::io;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{BootInstant, ConfigGates, PolicyLogProbe as _, ProbeError};
use krafka::consumer::FetchMetadataResult;
use krafka::error::ErrorCode;
use krafka::testing::{ApiKey, Control, FakeBroker, Fault};
use krafka::{KrafkaError, PartitionInfo};
use test_support::boot_clock::FakeBootClock;
use test_support::log::LogRecorder;
use tokio::time::Instant;
use tracing::Level;

use super::join::{self, Asks};
use super::judge::{Leadership, agreed};
use super::{KrafkaPolicyLogProbe, Layout, ask_broker, layout_of, leadership_of, report_close};
use crate::kafka::settings::{KafkaSecurity, KafkaSettings};

const TOPIC: &str = "iam-state-unit";

/// The brokers of the cluster. krafka races up to three connections of the brokers it knows in a
/// random order, and the open one to the seed wins when it is among them, so only a cluster of
/// more than three brokers shows a client that asks a broker other than its seed.
const BROKERS: i32 = 9;

/// How often one broker is asked: a client that knew all the brokers would be answered by its
/// seed every time with a chance of one in 3^12.
const ASKS: usize = 12;

/// How long a wait for the brokers may take, far above what any of them needs.
const BOUND: Duration = Duration::from_secs(20);

/// The end of `wait`: one that misses its end fails the test instead of hanging it.
async fn bounded<T>(wait: impl Future<Output = T>) -> T {
    tokio::time::timeout(BOUND, wait)
        .await
        .expect("the wait for the brokers ends")
}

async fn first_answers<T>(asks: Asks<T>, needed: usize, late: Asks<T>) -> (Vec<T>, Asks<T>) {
    bounded(join::first_answers(asks, needed, late)).await
}

/// A probe whose waits for the brokers are bounded.
struct BoundedProbe(KrafkaPolicyLogProbe);

impl Deref for BoundedProbe {
    type Target = KrafkaPolicyLogProbe;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl BoundedProbe {
    async fn probe(&self) -> Result<FreshnessProof, ProbeError> {
        bounded(self.0.probe()).await
    }

    async fn replica_views(&self, layout: &Layout, needed: usize) -> Vec<Leadership> {
        bounded(self.0.replica_views(layout, needed)).await
    }
}

/// The settings of a client that is seeded with the broker `node` only.
fn seeded_with(broker: &FakeBroker, node: i32) -> KafkaSettings {
    KafkaSettings {
        bootstrap_servers: broker.broker_addr(node).unwrap().to_string(),
        security: KafkaSecurity::Plaintext,
        client_id: "iam-gateway-probe-unit".to_owned(),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(5),
        retry_delay: Duration::from_millis(100),
        gates: ConfigGates::Relaxed,
        policy_topic: TOPIC.to_owned(),
        events_topic: "unused-events-topic".to_owned(),
    }
}

/// The views of [`ASKS`] clients, asked at once, that are all seeded with the broker `node`.
async fn asked(broker: &FakeBroker, node: i32) -> Vec<Option<Leadership>> {
    let mut asks: Asks<Option<Leadership>> = Vec::new();
    for _ in 0..ASKS {
        let view = ask_broker(seeded_with(broker, node));
        asks.push((node, Box::pin(async move { Some(view.await) })));
    }
    first_answers(asks, ASKS, Vec::new()).await.0
}

/// Makes the broker `node` answer a request for the state topic with an error, so that its view
/// differs from that of the other brokers. A request that names no topic, as the one of `connect`,
/// is answered as usual.
fn hide_topic_on(broker: &FakeBroker, node: i32) {
    let _handle = broker.inject(
        Fault::new(ApiKey::Metadata)
            .topic(TOPIC)
            .node(node)
            .then(Control::Error(ErrorCode::TopicAuthorizationFailed)),
    );
}

#[tokio::test]
async fn the_view_of_a_seeded_client_comes_from_its_seed_and_from_no_other_broker() {
    let broker = FakeBroker::start_cluster(usize::try_from(BROKERS).unwrap())
        .await
        .unwrap();
    assert!(broker.create_topic(TOPIC, 1));
    for seed in 0..3 {
        broker.clear_faults();
        for other in (0..BROKERS).filter(|node| *node != seed) {
            hide_topic_on(&broker, other);
        }
        let only_the_seed_sees_it = asked(&broker, seed).await;
        broker.clear_faults();
        hide_topic_on(&broker, seed);
        let only_the_seed_does_not = asked(&broker, seed).await;

        assert_eq!(only_the_seed_sees_it.len(), ASKS);
        assert!(
            only_the_seed_sees_it.iter().all(Option::is_some),
            "seed {seed}: {only_the_seed_sees_it:?}"
        );
        assert_eq!(only_the_seed_does_not, vec![None; ASKS], "seed {seed}");
    }
}

#[tokio::test]
async fn the_rebootstrap_of_a_seeded_client_is_not_logged() {
    let broker = FakeBroker::start().await.unwrap();
    assert!(broker.create_topic(TOPIC, 1));
    let (recorder, _guard) = LogRecorder::install();

    let view = ask_broker(seeded_with(&broker, 0)).await;

    assert!(view.is_some());
    let lines = recorder.lines();
    assert!(
        lines.iter().all(|line| line.level != Level::WARN),
        "{lines:?}"
    );
}

/// The metadata of a topic of one partition on a broker of its own.
async fn metadata() -> FetchMetadataResult {
    let broker = FakeBroker::start().await.unwrap();
    broker.with_state(|state| assert!(state.create_topic(TOPIC, 1)));
    let kafka = broker.kafka().connect().await.unwrap();
    let consumer = kafka.consumer_without_group().build().await.unwrap();
    let topic = TOPIC.to_owned();
    let answer = consumer.fetch_metadata(Some(&topic)).await.unwrap();
    drop(consumer);
    answer
}

/// The metadata of the only partition of that topic.
async fn partition() -> PartitionInfo {
    metadata()
        .await
        .topics
        .into_iter()
        .find(|found| found.name == TOPIC)
        .unwrap()
        .partitions
        .get(&0)
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn a_partition_with_a_leader_and_an_epoch_is_led() {
    let partition = partition().await;

    let led = leadership_of(&partition);

    assert!(led.is_ok(), "{led:?}");
}

#[tokio::test]
async fn a_partition_without_a_leader_or_without_an_epoch_is_unavailable() {
    let healthy = partition().await;
    let mut leaderless = healthy.clone();
    leaderless.leader = -1;
    let mut epochless = healthy;
    epochless.leader_epoch = -1;

    let without_leader = leadership_of(&leaderless);
    let without_epoch = leadership_of(&epochless);

    assert!(matches!(without_leader, Err(ProbeError::Unavailable(_))));
    assert!(matches!(without_epoch, Err(ProbeError::Unavailable(_))));
}

#[test]
fn a_reader_that_closes_cleanly_is_not_reported() {
    let (recorder, _guard) = LogRecorder::install();

    report_close(Ok(()));

    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn a_reader_that_does_not_close_cleanly_is_one_warning() {
    let (recorder, _guard) = LogRecorder::install();

    report_close(Err(KrafkaError::network(io::Error::other("broken pipe"))));

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::WARN);
    assert!(lines[0].field("error").unwrap().contains("broken pipe"));
}

#[tokio::test]
async fn the_layout_holds_the_topic_its_state_partition_and_the_brokers() {
    let answer = metadata().await;

    let layout = layout_of(answer.topics, answer.brokers, TOPIC).unwrap();

    assert_eq!(layout.topic.name, TOPIC);
    assert_eq!(layout.partition.partition, 0);
    assert_eq!(layout.brokers.len(), 1);
}

#[tokio::test]
async fn a_topic_the_cluster_does_not_list_is_unavailable() {
    let answer = metadata().await;

    let layout = layout_of(answer.topics, answer.brokers, "another-topic");

    assert!(matches!(layout, Err(ProbeError::Unavailable(_))));
}

#[tokio::test]
async fn a_topic_without_the_state_partition_is_unavailable() {
    let mut answer = metadata().await;
    for topic in &mut answer.topics {
        topic.partitions.clear();
    }

    let layout = layout_of(answer.topics, answer.brokers, TOPIC);

    assert!(matches!(layout, Err(ProbeError::Unavailable(_))));
}

/// The settings of a client that is seeded with `broker` and reads `topic`.
fn settings_of(broker: &FakeBroker, topic: &str) -> KafkaSettings {
    KafkaSettings {
        bootstrap_servers: broker.bootstrap_servers(),
        security: KafkaSecurity::Plaintext,
        client_id: "iam-probe-unit".to_owned(),
        connect_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        retry_delay: Duration::from_millis(10),
        gates: ConfigGates::Relaxed,
        policy_topic: topic.to_owned(),
        events_topic: "iam-events-unit".to_owned(),
    }
}

#[tokio::test]
async fn a_broker_is_asked_for_the_state_partition_of_the_state_topic_only() {
    let broker = FakeBroker::start().await.unwrap();
    broker.with_state(|state| assert!(state.create_topic(TOPIC, 1)));

    let listed = ask_broker(settings_of(&broker, TOPIC)).await;
    let unlisted = ask_broker(settings_of(&broker, "another-topic")).await;

    assert!(listed.is_some(), "{listed:?}");
    assert_eq!(unlisted, None);
}

#[tokio::test]
async fn a_broker_that_gives_no_view_is_logged() {
    let broker = FakeBroker::start_cluster(2).await.unwrap();
    assert!(broker.create_topic(TOPIC, 1));
    let settings = seeded_with(&broker, 1);
    broker.crash(1);
    let (log, _guard) = LogRecorder::install();

    let view = ask_broker(settings).await;

    assert_eq!(view, None);
    let failure = log.only_failure();
    assert!(
        failure.starts_with(
            "WARN a broker gave the freshness probe no view operation=kafka.metadata \
             dependency=message_broker error.kind=connection_lost error="
        ),
        "{failure}"
    );
}

/// A probe that is seeded with the broker 0 only, and its cluster of three brokers, all replicas of
/// the state partition, which the broker 1 leads.
async fn probed_cluster() -> (FakeBroker, BoundedProbe) {
    gated_cluster(ConfigGates::Relaxed).await
}

/// The same under `gates`.
async fn gated_cluster(gates: ConfigGates) -> (FakeBroker, BoundedProbe) {
    let broker = FakeBroker::start_cluster(3).await.unwrap();
    broker.with_state(|state| {
        assert!(state.create_topic(TOPIC, 1));
        let partition = state.partition_mut(TOPIC, 0).unwrap();
        partition.leader = 1;
        partition.replicas = vec![0, 1, 2];
        partition.isr = partition.replicas.clone();
    });
    let clock = FakeBootClock::starting_at(BootInstant::from_elapsed(Duration::from_secs(1)));
    let settings = KafkaSettings {
        gates,
        ..seeded_with(&broker, 0)
    };
    let probe = KrafkaPolicyLogProbe::new(settings, Arc::new(clock));
    (broker, BoundedProbe(probe))
}

#[tokio::test]
async fn a_replica_broker_that_hangs_does_not_delay_the_views_of_the_majority() {
    let (broker, probe) = probed_cluster().await;
    let consumer = probe.consumer().await.unwrap();
    let layout = probe.layout(&consumer).await.unwrap();
    drop(consumer);
    let hang = Duration::from_secs(4);
    let _handle = broker.inject(
        Fault::new(ApiKey::Metadata)
            .topic(TOPIC)
            .node(2)
            .then(Control::Delay(hang)),
    );
    let started = Instant::now();

    let views = probe.replica_views(&layout, 2).await;

    assert_eq!(views, vec![leadership_of(&layout.partition).unwrap(); 2]);
    assert!(started.elapsed() < hang, "{:?}", started.elapsed());
    assert_eq!(probe.late().len(), 1);
}

#[tokio::test]
async fn one_failure_keeps_the_reader_which_still_knows_the_other_brokers() {
    let (broker, probe) = probed_cluster().await;
    assert!(probe.probe().await.is_ok());
    broker.with_state(|state| state.partition_mut(TOPIC, 0).unwrap().leader = -1);
    let failed = probe.probe().await;
    broker.with_state(|state| state.partition_mut(TOPIC, 0).unwrap().leader = 1);
    broker.crash(0);
    // Lets the reader see its connection to the crashed broker close.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let next = probe.probe().await;

    assert!(
        matches!(failed, Err(ProbeError::Unavailable(_))),
        "{failed:?}"
    );
    assert!(next.is_ok(), "{next:?}");
}

#[tokio::test]
async fn only_the_second_failure_in_a_row_closes_the_reader() {
    let (broker, probe) = probed_cluster().await;
    let lead = |leader| {
        broker.with_state(|state| state.partition_mut(TOPIC, 0).unwrap().leader = leader);
    };
    let mut open = Vec::new();
    for leader in [-1, 1, -1, -1] {
        lead(leader);
        assert_eq!(probe.probe().await.is_ok(), leader == 1);
        open.push(probe.consumer.lock().unwrap().is_some());
    }

    assert_eq!(open, vec![true, true, true, false]);
}

#[tokio::test]
async fn a_broker_that_hangs_over_many_probes_keeps_two_open_questions_at_most() {
    let (broker, probe) = probed_cluster().await;
    let consumer = probe.consumer().await.unwrap();
    let layout = probe.layout(&consumer).await.unwrap();
    drop(consumer);
    let _handle = broker.inject(
        Fault::new(ApiKey::Metadata)
            .topic(TOPIC)
            .node(2)
            .then(Control::Silence),
    );

    let mut open = Vec::new();
    for _ in 0..5 {
        assert_eq!(probe.replica_views(&layout, 2).await.len(), 2);
        open.push(probe.late().len());
    }

    assert_eq!(open, vec![1, 2, 2, 2, 2]);
}

#[tokio::test]
async fn a_late_answer_with_an_old_epoch_does_not_reach_the_next_probe() {
    let (broker, probe) = probed_cluster().await;
    let consumer = probe.consumer().await.unwrap();
    let layout = probe.layout(&consumer).await.unwrap();
    drop(consumer);
    let old_answer = Control::Delay(Duration::from_secs(1));
    let fault = broker.inject(
        Fault::new(ApiKey::Metadata)
            .topic(TOPIC)
            .node(2)
            .then(Control::ApplyThen(Box::new(old_answer))),
    );
    assert_eq!(probe.replica_views(&layout, 2).await.len(), 2);
    // Nothing carries a late question on between two probes, so this does until it is asked.
    bounded(async {
        while fault.hits() == 0 {
            let late = std::mem::take(&mut *probe.late());
            let (_none, late) = first_answers(Vec::new(), 0, late).await;
            *probe.late() = late;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    fault.remove();
    assert!(broker.bump_leader_epoch(TOPIC, 0));
    // The old answer has arrived by the time the next probe carries its question on.
    tokio::time::sleep(Duration::from_secs(1)).await;

    let next = probe.probe().await;

    assert!(next.is_ok(), "{next:?}");
}

#[tokio::test]
async fn a_reassignment_that_lists_five_replicas_needs_four_answers_under_enforced_gates() {
    let (broker, probe) = gated_cluster(ConfigGates::Enforce).await;
    assert!(probe.probe().await.is_ok());
    broker.with_state(|state| {
        state.partition_mut(TOPIC, 0).unwrap().replicas = vec![0, 1, 2, 7, 8];
    });

    let outcome = probe.probe().await;

    assert_eq!(
        outcome,
        Err(ProbeError::QuorumShort {
            answered: 3,
            needed: 4
        })
    );
}

/// What the probe concludes when it knows `own` and the replicas answer with `views`, each after
/// its delay in milliseconds, and two answers are enough.
async fn concluded(
    own: Leadership,
    views: [(u64, Leadership); 3],
) -> Result<Leadership, ProbeError> {
    let mut asks: Asks<Leadership> = Vec::new();
    for (node, (millis, view)) in (0..).zip(views) {
        asks.push((
            node,
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(millis)).await;
                Some(view)
            }),
        ));
    }
    let (first, _late) = first_answers(asks, 2, Vec::new()).await;
    agreed(own, &first)
}

const STALE: Leadership = Leadership {
    leader: 1,
    epoch: 4,
};
const FRESH: Leadership = Leadership {
    leader: 2,
    epoch: 5,
};

#[tokio::test(start_paused = true)]
async fn one_stale_view_in_the_first_majority_voids_the_proof() {
    for own in [STALE, FRESH] {
        let outcome = concluded(own, [(1, STALE), (2, FRESH), (3, FRESH)]).await;

        assert_eq!(outcome, Err(ProbeError::LeaderDisagreement));
    }
}

/// The condition of ADR 0024 (T15): no write was acknowledged under the new epoch while two of
/// three replicas report the old one, so the slower fresh replica need not be waited for.
#[tokio::test(start_paused = true)]
async fn a_stale_leader_and_a_stale_follower_agree_before_a_slower_fresh_replica() {
    let slow = concluded(STALE, [(1, STALE), (2, STALE), (3, FRESH)]).await;
    let quick = concluded(STALE, [(2, STALE), (3, STALE), (1, FRESH)]).await;

    assert_eq!(slow, Ok(STALE));
    assert_eq!(quick, Err(ProbeError::LeaderDisagreement));
}

#[tokio::test]
async fn a_bootstrap_address_that_does_not_answer_yields_no_proof_and_no_reader() {
    let (broker, probe) = probed_cluster().await;
    broker.crash(0);

    for _ in 0..2 {
        let outcome = probe.probe().await;

        assert!(
            matches!(outcome, Err(ProbeError::Unavailable(_))),
            "{outcome:?}"
        );
        assert!(probe.consumer.lock().unwrap().is_none());
    }
}
