use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{DecisionEffect, IamUnitOfWork as _, PropagationOutcome, WriteMode};
use test_support::clock::ManualClock;
use test_support::log::LogRecorder;
use test_support::propagation_store::FakePropagationStore;
use test_support::seed::TestRng;
use test_support::unit_of_work::{FakeIamUnitOfWork, iam_change};

use super::PublishingUnitOfWork;
use crate::log_fixtures::entries;

const TIMEOUT: Duration = Duration::from_secs(5);

fn unit(
    inner: FakeIamUnitOfWork,
    store: &Arc<FakePropagationStore>,
    clock: &Arc<ManualClock>,
) -> PublishingUnitOfWork {
    PublishingUnitOfWork::new(
        Arc::new(inner),
        Arc::<FakePropagationStore>::clone(store),
        Arc::<ManualClock>::clone(clock),
        TIMEOUT,
    )
}

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::at(
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(1_000))
            .unwrap(),
    ))
}

#[tokio::test(start_paused = true)]
async fn a_published_version_returns_its_offset_and_stores_the_outcome() {
    let store = Arc::new(FakePropagationStore::publishing(1, 42));
    let unit = unit(FakeIamUnitOfWork::new(), &store, &clock());
    let change = iam_change(&mut TestRng::from_seed(1), DecisionEffect::Affected, 0);

    let receipt = unit.commit(change, WriteMode::Published).await.unwrap();

    assert_eq!(
        receipt.propagation(),
        Some(PropagationOutcome::Published { offset: 42 })
    );
    assert_eq!(
        store.recorded(),
        vec![(
            receipt.change_id(),
            PropagationOutcome::Published { offset: 42 }
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn a_version_that_is_not_acknowledged_in_time_is_committed_pending() {
    let store = Arc::new(FakePropagationStore::new());
    let clock = clock();
    let unit = PublishingUnitOfWork::new(
        Arc::new(FakeIamUnitOfWork::new()),
        Arc::<FakePropagationStore>::clone(&store),
        Arc::<ManualClock>::clone(&clock),
        Duration::ZERO,
    );
    let change = iam_change(&mut TestRng::from_seed(2), DecisionEffect::Affected, 0);

    let receipt = unit.commit(change, WriteMode::Published).await.unwrap();

    assert_eq!(
        receipt.propagation(),
        Some(PropagationOutcome::CommittedPending)
    );
    assert_eq!(
        store.recorded(),
        vec![(receipt.change_id(), PropagationOutcome::CommittedPending)]
    );
}

#[tokio::test(start_paused = true)]
async fn the_wait_ends_when_the_clock_passes_the_timeout() {
    let store = Arc::new(FakePropagationStore::new());
    let clock = clock();
    let unit = unit(FakeIamUnitOfWork::new(), &store, &clock);
    let change = iam_change(&mut TestRng::from_seed(3), DecisionEffect::Affected, 0);
    let mover = Arc::clone(&clock);
    let advance = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        mover.advance(TIMEOUT);
    });

    let receipt = unit.commit(change, WriteMode::Published).await.unwrap();
    advance.await.unwrap();

    assert_eq!(
        receipt.propagation(),
        Some(PropagationOutcome::CommittedPending)
    );
    assert!(store.polls() > 1);
}

#[tokio::test(start_paused = true)]
async fn a_change_that_does_not_affect_decisions_waits_for_nothing() {
    let store = Arc::new(FakePropagationStore::new());
    let unit = unit(FakeIamUnitOfWork::new(), &store, &clock());
    let change = iam_change(&mut TestRng::from_seed(4), DecisionEffect::Unaffected, 0);

    let receipt = unit.commit(change, WriteMode::Published).await.unwrap();

    assert_eq!(receipt.propagation(), None);
    assert_eq!(store.polls(), 0);
    assert_eq!(store.recorded().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_offset_leaves_the_version_unconfirmed_and_is_logged() {
    let (log, _guard) = LogRecorder::install();
    let store = Arc::new(FakePropagationStore::failing());
    let unit = unit(FakeIamUnitOfWork::new(), &store, &clock());
    let change = iam_change(&mut TestRng::from_seed(5), DecisionEffect::Affected, 0);

    let receipt = unit.commit(change, WriteMode::Published).await.unwrap();

    assert_eq!(
        receipt.propagation(),
        Some(PropagationOutcome::CommittedPending)
    );
    assert_eq!(
        entries(&log),
        [
            "WARN the published offset of a policy version could not be read \
             operation=policy.read_offset dependency=database error.kind=other \
             error=the repository is unavailable: in-memory store failure",
            "WARN the propagation outcome of a committed change was not stored \
             operation=policy.save_propagation dependency=database error.kind=other \
             error=the repository is unavailable: in-memory store failure",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_refused_commit_waits_for_nothing() {
    let store = Arc::new(FakePropagationStore::new());
    let unit = unit(FakeIamUnitOfWork::failing(), &store, &clock());
    let change = iam_change(&mut TestRng::from_seed(6), DecisionEffect::Affected, 0);

    let error = unit.commit(change, WriteMode::Published).await.unwrap_err();

    assert!(matches!(error, iam_domain::RepositoryError::Unavailable(_)));
    assert_eq!(store.polls(), 0);
}

mod fenced {
    use std::sync::Mutex;

    use iam_domain::{ContainerState, FenceOutcome, GatewayPod};
    use test_support::boot_clock::FakeBootClock;

    use super::*;
    use crate::sync_fence_coordinator::{SyncFenceCoordinator, SyncFencePorts, SyncFenceSettings};
    use crate::sync_fence_fixtures::{FakeLister, FakePoller};
    use crate::write_mode_request::{record, scoped};

    fn fenced_unit(store: &Arc<FakePropagationStore>, failing_list: bool) -> PublishingUnitOfWork {
        let boot_clock = Arc::new(FakeBootClock::new());
        let pods = vec![GatewayPod::new(
            "gateway-a".to_owned(),
            Some("10.0.0.1".to_owned()),
            9090,
            ContainerState::Running,
        )];
        let coordinator = Arc::new(SyncFenceCoordinator::new(
            SyncFencePorts {
                pods: Arc::new(FakeLister {
                    pods: Mutex::new(pods),
                    failing: failing_list,
                }),
                poller: Arc::new(FakePoller::default()),
                clock: Arc::<FakeBootClock>::clone(&boot_clock),
            },
            SyncFenceSettings {
                hard_bound: TIMEOUT,
                margin: Duration::from_millis(500),
            },
        ));
        unit(FakeIamUnitOfWork::new(), store, &clock())
            .with_sync_fence(coordinator, Arc::<FakeBootClock>::clone(&boot_clock))
    }

    async fn commit_requesting(
        unit: &PublishingUnitOfWork,
        mode: Option<WriteMode>,
    ) -> iam_domain::ChangeReceipt {
        scoped(async {
            record(mode);
            let change = iam_change(&mut TestRng::from_seed(7), DecisionEffect::Affected, 0);
            unit.commit(change, WriteMode::Published).await.unwrap()
        })
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn a_propagated_request_waits_for_the_pods_after_the_acknowledgement() {
        let store = Arc::new(FakePropagationStore::publishing(1, 42));
        let unit = fenced_unit(&store, false);

        let receipt = commit_requesting(&unit, Some(WriteMode::Propagated)).await;

        assert_eq!(
            receipt.propagation(),
            Some(PropagationOutcome::Propagated {
                offset: 42,
                fence: FenceOutcome::new(1, 0),
            })
        );
        assert_eq!(store.recorded().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_without_a_mode_stays_published() {
        let store = Arc::new(FakePropagationStore::publishing(1, 42));
        let unit = fenced_unit(&store, false);

        let receipt = commit_requesting(&unit, None).await;

        assert_eq!(
            receipt.propagation(),
            Some(PropagationOutcome::Published { offset: 42 })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_propagated_request_without_a_fence_is_served_as_published() {
        let store = Arc::new(FakePropagationStore::publishing(1, 42));
        let unit = unit(FakeIamUnitOfWork::new(), &store, &clock());

        let receipt = commit_requesting(&unit, Some(WriteMode::Propagated)).await;

        assert_eq!(
            receipt.propagation(),
            Some(PropagationOutcome::Published { offset: 42 })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_pod_list_that_fails_leaves_the_write_committed_pending_and_is_logged() {
        let (log, _guard) = LogRecorder::install();
        let store = Arc::new(FakePropagationStore::publishing(1, 42));
        let unit = fenced_unit(&store, true);

        let receipt = commit_requesting(&unit, Some(WriteMode::Propagated)).await;

        assert_eq!(
            receipt.propagation(),
            Some(PropagationOutcome::CommittedPending)
        );
        assert_eq!(
            entries(&log),
            [
                "WARN the gateway pods could not be listed; the write is not confirmed in force \
                 operation=kubernetes.list_pods dependency=kubernetes error.kind=other \
                 error=the gateway pods cannot be listed: the API is down"
            ]
        );
    }
}
