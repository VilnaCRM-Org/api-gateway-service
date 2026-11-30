use std::sync::{Arc, Mutex};
use std::time::Duration;

use iam_domain::{BootClock, ContainerState, FenceStatus, GatewayPod, PropagationStore};
use shared_domain::{Query as _, QueryHandler as _};
use test_support::boot_clock::FakeBootClock;
use test_support::propagation_store::FakePropagationStore;

use super::{GetPolicyVersionPropagationQuery, GetPolicyVersionPropagationQueryHandler};
use crate::error::IamError;
use crate::sync_fence_coordinator::{SyncFenceCoordinator, SyncFencePorts, SyncFenceSettings};
use crate::sync_fence_fixtures::{Behaviour, FakeLister, FakePoller};

const HARD_BOUND: Duration = Duration::from_secs(5);
const MARGIN: Duration = Duration::from_millis(500);

fn pod(name: &str) -> GatewayPod {
    GatewayPod::new(
        name.to_owned(),
        Some("10.0.0.1".to_owned()),
        9090,
        ContainerState::Running,
    )
}

fn handler(
    store: FakePropagationStore,
    poller: &Arc<FakePoller>,
    listing_fails: bool,
) -> GetPolicyVersionPropagationQueryHandler {
    let clock = Arc::new(FakeBootClock::new());
    let coordinator = Arc::new(SyncFenceCoordinator::new(
        SyncFencePorts {
            pods: Arc::new(FakeLister {
                pods: Mutex::new(vec![pod("gateway-a"), pod("gateway-b")]),
                failing: listing_fails,
            }),
            poller: Arc::<FakePoller>::clone(poller),
            clock: Arc::<FakeBootClock>::clone(&clock),
        },
        SyncFenceSettings {
            hard_bound: HARD_BOUND,
            margin: MARGIN,
        },
    ));
    let store: Arc<dyn PropagationStore> = Arc::new(store);
    let boot_clock: Arc<dyn BootClock> = clock;
    GetPolicyVersionPropagationQueryHandler::new(store, coordinator, boot_clock)
}

fn violation_code(error: &IamError) -> Option<&str> {
    let IamError::Invalid(violations) = error else {
        return None;
    };
    violations.first().map(|violation| violation.code.as_str())
}

#[test]
fn the_query_is_named_after_its_type() {
    assert_eq!(
        GetPolicyVersionPropagationQuery::NAME,
        "GetPolicyVersionPropagationQuery"
    );
}

#[tokio::test(start_paused = true)]
async fn a_published_version_that_every_pod_enforces_is_complete() {
    let poller = Arc::new(FakePoller::default());
    let handler = handler(FakePropagationStore::publishing(4, 10), &poller, false);

    let propagation = handler
        .handle(GetPolicyVersionPropagationQuery { version: 4 })
        .await
        .unwrap();

    assert_eq!(propagation.version.value(), 4);
    assert_eq!(propagation.outcome.status(), FenceStatus::Complete);
    assert_eq!(
        (
            propagation.outcome.acknowledged(),
            propagation.outcome.timed_out()
        ),
        (2, 0)
    );
    assert_eq!(poller.calls_of("gateway-a"), vec![4]);
}

#[tokio::test(start_paused = true)]
async fn a_paused_pod_makes_the_wait_bounded() {
    let poller = Arc::new(FakePoller::default());
    poller.behave("gateway-b", Behaviour::Paused);
    let handler = handler(FakePropagationStore::publishing(4, 10), &poller, false);
    let started = tokio::time::Instant::now();

    let propagation = handler
        .handle(GetPolicyVersionPropagationQuery { version: 4 })
        .await
        .unwrap();

    assert_eq!(propagation.outcome.status(), FenceStatus::Bounded);
    assert_eq!(
        (
            propagation.outcome.acknowledged(),
            propagation.outcome.timed_out()
        ),
        (1, 1)
    );
    assert_eq!(started.elapsed(), HARD_BOUND + MARGIN);
}

#[tokio::test]
async fn a_version_that_is_not_published_is_a_violation() {
    let poller = Arc::new(FakePoller::default());
    let handler = handler(FakePropagationStore::new(), &poller, false);

    let error = handler
        .handle(GetPolicyVersionPropagationQuery { version: 9 })
        .await
        .unwrap_err();

    assert_eq!(violation_code(&error), Some("not_published"));
    assert_eq!(poller.calls_of("gateway-a"), Vec::<i64>::new());
}

#[tokio::test]
async fn a_negative_version_is_a_violation() {
    let poller = Arc::new(FakePoller::default());
    let handler = handler(FakePropagationStore::new(), &poller, false);

    let error = handler
        .handle(GetPolicyVersionPropagationQuery { version: -1 })
        .await
        .unwrap_err();

    assert_eq!(violation_code(&error), Some("policy_version"));
}

#[tokio::test]
async fn a_pod_list_that_fails_is_unavailable() {
    let poller = Arc::new(FakePoller::default());
    let handler = handler(FakePropagationStore::publishing(4, 10), &poller, true);

    let error = handler
        .handle(GetPolicyVersionPropagationQuery { version: 4 })
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::PropagationUnavailable));
}

#[tokio::test]
async fn a_failing_store_is_a_storage_error() {
    let poller = Arc::new(FakePoller::default());
    let handler = handler(FakePropagationStore::failing(), &poller, false);

    let error = handler
        .handle(GetPolicyVersionPropagationQuery { version: 4 })
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)));
}
