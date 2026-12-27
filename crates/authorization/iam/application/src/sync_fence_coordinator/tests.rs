use crate::log_fixtures::entries;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use test_support::log::LogRecorder;

use iam_domain::{BootInstant, ContainerState, GatewayPod, PolicyVersion};
use test_support::boot_clock::FakeBootClock;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::{SyncFenceCoordinator, SyncFencePorts, SyncFenceSettings};
use crate::sync_fence_fixtures::{Behaviour, FakeLister, FakePoller};

const HARD_BOUND: Duration = Duration::from_secs(5);
const MARGIN: Duration = Duration::from_millis(500);

struct Rig {
    lister: Arc<FakeLister>,
    poller: Arc<FakePoller>,
    clock: Arc<FakeBootClock>,
    coordinator: Arc<SyncFenceCoordinator>,
}

fn pod(name: &str, state: ContainerState) -> GatewayPod {
    GatewayPod::new(name.to_owned(), Some("10.0.0.1".to_owned()), 9090, state)
}

fn rig(pods: Vec<GatewayPod>, failing: bool) -> Rig {
    let lister = Arc::new(FakeLister {
        pods: Mutex::new(pods),
        failing,
    });
    let poller = Arc::new(FakePoller::default());
    let clock = Arc::new(FakeBootClock::new());
    let coordinator = Arc::new(SyncFenceCoordinator::new(
        SyncFencePorts {
            pods: Arc::<FakeLister>::clone(&lister),
            poller: Arc::<FakePoller>::clone(&poller),
            clock: Arc::<FakeBootClock>::clone(&clock),
        },
        SyncFenceSettings {
            hard_bound: HARD_BOUND,
            margin: MARGIN,
        },
    ));
    Rig {
        lister,
        poller,
        clock,
        coordinator,
    }
}

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

fn running_pods() -> Vec<GatewayPod> {
    vec![
        pod("gateway-a", ContainerState::Running),
        pod("gateway-b", ContainerState::Running),
    ]
}

#[tokio::test(start_paused = true)]
async fn every_polled_pod_answering_is_complete() {
    let rig = rig(running_pods(), false);

    let outcome = rig
        .coordinator
        .fence(version(4), 10, rig.clock_now())
        .await
        .unwrap();

    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (2, 0));
    assert_eq!(rig.poller.calls_of("gateway-a"), vec![4]);
}

#[tokio::test(start_paused = true)]
async fn only_the_running_pod_is_polled_and_the_others_count_as_complete() {
    let rig = rig(
        vec![
            pod("pending", ContainerState::NotStarted),
            pod("gone", ContainerState::Terminated),
            pod("running", ContainerState::Running),
        ],
        false,
    );

    let outcome = rig
        .coordinator
        .fence(version(4), 10, rig.clock_now())
        .await
        .unwrap();

    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (3, 0));
    assert_eq!(rig.poller.calls_of("pending"), Vec::<i64>::new());
    assert_eq!(rig.poller.calls_of("gone"), Vec::<i64>::new());
    assert_eq!(rig.poller.calls_of("running"), vec![4]);
}

#[tokio::test(start_paused = true)]
async fn a_paused_pod_bounds_the_fence_at_the_hard_bound_plus_the_margin() {
    let rig = rig(running_pods(), false);
    rig.poller.behave("gateway-b", Behaviour::Paused);
    let started = Instant::now();

    let outcome = rig
        .coordinator
        .fence(version(4), 10, rig.clock_now())
        .await
        .unwrap();

    assert_eq!(started.elapsed(), HARD_BOUND + MARGIN);
    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn the_highest_bound_a_pod_reported_lengthens_the_wait() {
    let rig = rig(running_pods(), false);
    rig.poller.behave(
        "gateway-a",
        Behaviour::Answers(Some(Duration::from_secs(15))),
    );
    rig.poller.behave(
        "gateway-b",
        Behaviour::Answers(Some(Duration::from_secs(5))),
    );
    let first = rig
        .coordinator
        .fence(version(4), 10, rig.clock_now())
        .await
        .unwrap();
    assert_eq!(first.timed_out(), 0);
    rig.poller.behave("gateway-a", Behaviour::Paused);
    let started = Instant::now();

    let outcome = rig
        .coordinator
        .fence(version(5), 11, rig.clock_now())
        .await
        .unwrap();

    assert_eq!(started.elapsed(), Duration::from_secs(15) + MARGIN);
    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn concurrent_writes_share_one_poll_per_pod_for_the_highest_version() {
    let rig = rig(running_pods(), false);
    let mut writes = JoinSet::new();
    for number in 1..=20_i64 {
        let coordinator = Arc::clone(&rig.coordinator);
        let t_ack = rig.clock_now();
        writes.spawn(async move { coordinator.fence(version(number), number, t_ack).await });
    }

    while let Some(joined) = writes.join_next().await {
        let outcome = joined.unwrap().unwrap();
        assert_eq!((outcome.acknowledged(), outcome.timed_out()), (2, 0));
    }

    assert_eq!(rig.poller.calls_of("gateway-a"), vec![20]);
    assert_eq!(rig.poller.calls_of("gateway-b"), vec![20]);
}

#[tokio::test(start_paused = true)]
async fn a_pod_list_that_fails_leaves_the_write_unconfirmed() {
    let rig = rig(Vec::new(), true);

    let result = rig.coordinator.fence(version(4), 10, rig.clock_now()).await;

    assert!(result.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_fleet_without_pods_is_complete_with_nothing_acknowledged() {
    let rig = rig(Vec::new(), false);
    rig.lister.pods.lock().unwrap().clear();

    let outcome = rig
        .coordinator
        .fence(version(4), 10, BootInstant::from_elapsed(Duration::ZERO))
        .await
        .unwrap();

    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_pod_that_does_not_hold_the_version_is_asked_again_until_the_bound() {
    let rig = rig(running_pods(), false);
    rig.poller.behave("gateway-b", Behaviour::Unanswered);
    let started = Instant::now();

    let outcome = rig
        .coordinator
        .fence(version(4), 10, rig.clock_now())
        .await
        .unwrap();

    assert_eq!(started.elapsed(), HARD_BOUND + MARGIN);
    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (1, 1));
    assert!(rig.poller.calls_of("gateway-b").len() > 1);
    assert_eq!(rig.poller.calls_of("gateway-a"), vec![4]);
}

#[tokio::test(start_paused = true)]
async fn an_older_version_asked_after_a_newer_one_does_not_lower_the_question() {
    let rig = rig(running_pods(), false);
    let mut writes = JoinSet::new();
    for number in (1..=20_i64).rev() {
        let coordinator = Arc::clone(&rig.coordinator);
        let t_ack = rig.clock_now();
        writes.spawn(async move { coordinator.fence(version(number), number, t_ack).await });
    }

    while let Some(joined) = writes.join_next().await {
        let outcome = joined.unwrap().unwrap();
        assert_eq!((outcome.acknowledged(), outcome.timed_out()), (2, 0));
    }

    assert_eq!(rig.poller.calls_of("gateway-a"), vec![20]);
}

impl Rig {
    fn clock_now(&self) -> BootInstant {
        use iam_domain::BootClock as _;
        self.clock.now()
    }
}

#[tokio::test]
async fn the_coordinator_hands_out_the_pod_list_it_counts_with() {
    let rig = rig(running_pods(), false);

    let listed = rig.coordinator.pods().list().await.unwrap();

    assert_eq!(listed.len(), 2);
}

#[test]
fn the_outcome_of_a_fence_is_a_metric() {
    let (log, _guard) = LogRecorder::install();

    super::record(iam_domain::FenceOutcome::new(2, 1));

    assert_eq!(
        entries(&log),
        [
            "INFO sync-fence outcome metric=sync_fence_outcomes_total status=bounded pods_acknowledged=2 pods_timed_out=1",
        ]
    );
}
