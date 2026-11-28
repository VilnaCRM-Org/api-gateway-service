use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use iam_domain::{
    ContainerState, GatewayPod, LogEpoch, PeerObservation, PolicyDigestValue, PolicyEpoch,
    PolicyVersion, Publication, PublishedHead, RelayEpoch,
};
use shared_domain::{Query as _, QueryHandler as _};
use test_support::clock::FixedClock;
use test_support::peer_freshness_reader::FakePeerFreshnessReader;
use test_support::policy_epoch::FakePolicyEpochRepository;
use test_support::publication_reader::FakePublicationReader;
use test_support::user_event_lag::FakeUserEventLag;

use super::{
    GetPolicyStatusQuery, GetPolicyStatusQueryHandler, POD_READ_TIMEOUT, PolicyStatusPorts,
};
use crate::error::IamError;
use crate::sync_fence_fixtures::FakeLister;

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

fn epoch() -> PolicyEpoch {
    PolicyEpoch::new(
        version(7),
        PolicyDigestValue::new(&[0; PolicyDigestValue::LENGTH]).unwrap(),
        LogEpoch::new(3).unwrap(),
        RelayEpoch::new(1).unwrap(),
        0,
    )
    .unwrap()
}

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_000))
        .unwrap()
}

fn pod(name: &str, address: Option<&str>, state: ContainerState) -> GatewayPod {
    GatewayPod::new(name.to_owned(), address.map(str::to_owned), 9090, state)
}

fn observation(applied: i64, proof_age_ms: u64) -> PeerObservation {
    PeerObservation {
        version: Some(version(applied)),
        fresh: true,
        proof_age: Some(Duration::from_millis(proof_age_ms)),
    }
}

struct Rig {
    epochs: FakePolicyEpochRepository,
    publication: FakePublicationReader,
    pods: FakeLister,
    freshness: Arc<FakePeerFreshnessReader>,
    lag: FakeUserEventLag,
}

fn fresh() -> Rig {
    Rig {
        epochs: FakePolicyEpochRepository::holding(epoch()),
        publication: FakePublicationReader::holding(Publication {
            head: Some(PublishedHead {
                version: version(6),
                offset: 41,
            }),
            oldest_unpublished_at: now().checked_sub(Duration::from_secs(12)),
        }),
        pods: FakeLister {
            pods: Mutex::new(vec![
                pod("gateway-1", Some("10.0.0.1"), ContainerState::Running),
                pod("gateway-2", Some("10.0.0.2"), ContainerState::Running),
            ]),
            failing: false,
        },
        freshness: Arc::new(FakePeerFreshnessReader::new()),
        lag: FakeUserEventLag::of(Duration::from_secs(4)),
    }
}

impl Rig {
    fn handler(self) -> GetPolicyStatusQueryHandler {
        GetPolicyStatusQueryHandler::new(PolicyStatusPorts {
            epochs: Arc::new(self.epochs),
            publication: Arc::new(self.publication),
            pods: Arc::new(self.pods),
            freshness: self.freshness,
            user_events: Arc::new(self.lag),
            clock: Arc::new(FixedClock::at(now())),
        })
    }
}

#[test]
fn the_query_is_named_after_its_type() {
    assert_eq!(GetPolicyStatusQuery::NAME, "GetPolicyStatusQuery");
}

#[tokio::test]
async fn the_status_reports_the_versions_the_epoch_the_ages_and_every_pod() {
    let rig = fresh();
    rig.freshness.report("10.0.0.1", observation(6, 250));
    rig.freshness.report("10.0.0.2", observation(5, 900));

    let status = rig.handler().handle(GetPolicyStatusQuery).await.unwrap();

    assert_eq!(status.committed_version, version(7));
    assert_eq!(
        status.published,
        Some(PublishedHead {
            version: version(6),
            offset: 41
        })
    );
    assert_eq!(status.log_epoch, LogEpoch::new(3).unwrap());
    assert_eq!(status.outbox_age, Duration::from_secs(12));
    assert_eq!(status.consumer_lag, Duration::from_secs(4));
    let pods: Vec<_> = status
        .pods
        .iter()
        .map(|pod| (pod.name.as_str(), pod.applied_version, pod.proof_age))
        .collect();
    assert_eq!(
        pods,
        vec![
            (
                "gateway-1",
                Some(version(6)),
                Some(Duration::from_millis(250))
            ),
            (
                "gateway-2",
                Some(version(5)),
                Some(Duration::from_millis(900))
            ),
        ]
    );
}

#[tokio::test]
async fn an_outbox_without_unpublished_rows_has_no_age() {
    let mut rig = fresh();
    rig.publication = FakePublicationReader::new();

    let status = rig.handler().handle(GetPolicyStatusQuery).await.unwrap();

    assert_eq!(status.outbox_age, Duration::ZERO);
    assert_eq!(status.published, None);
}

#[tokio::test]
async fn a_row_written_in_the_future_has_no_age() {
    let mut rig = fresh();
    rig.publication = FakePublicationReader::holding(Publication {
        head: None,
        oldest_unpublished_at: Some(now() + Duration::from_secs(5)),
    });

    let status = rig.handler().handle(GetPolicyStatusQuery).await.unwrap();

    assert_eq!(status.outbox_age, Duration::ZERO);
}

#[tokio::test]
async fn a_pod_that_does_not_answer_reports_nothing() {
    let rig = fresh();
    rig.freshness.report("10.0.0.1", observation(7, 100));

    let status = rig.handler().handle(GetPolicyStatusQuery).await.unwrap();

    let silent = &status.pods[1];
    assert_eq!(silent.name, "gateway-2");
    assert_eq!((silent.applied_version, silent.proof_age), (None, None));
}

#[tokio::test(start_paused = true)]
async fn a_pod_that_hangs_is_given_up_after_the_read_timeout() {
    let rig = fresh();
    rig.freshness.report("10.0.0.1", observation(7, 100));
    rig.freshness.hang("10.0.0.2");
    let started = tokio::time::Instant::now();

    let status = rig.handler().handle(GetPolicyStatusQuery).await.unwrap();

    assert_eq!(started.elapsed(), POD_READ_TIMEOUT);
    assert_eq!(status.pods[0].applied_version, Some(version(7)));
    assert_eq!(status.pods[1].applied_version, None);
}

#[tokio::test]
async fn a_pod_that_runs_no_gateway_or_has_no_address_is_not_asked() {
    let rig = fresh();
    rig.freshness.report_all(observation(7, 100));
    *rig.pods.pods.lock().unwrap() = vec![
        pod("pending", None, ContainerState::NotStarted),
        pod("gone", Some("10.0.0.3"), ContainerState::Terminated),
        pod("no-address", None, ContainerState::Running),
    ];
    let freshness = Arc::clone(&rig.freshness);

    let status = rig.handler().handle(GetPolicyStatusQuery).await.unwrap();

    assert_eq!(freshness.asked(), Vec::<String>::new());
    assert_eq!(status.pods.len(), 3);
    assert!(
        status
            .pods
            .iter()
            .all(|pod| pod.applied_version.is_none() && pod.proof_age.is_none())
    );
}

#[tokio::test]
async fn unreadable_kafka_metadata_is_unavailable() {
    let mut rig = fresh();
    rig.lag = FakeUserEventLag::unavailable();

    let error = rig
        .handler()
        .handle(GetPolicyStatusQuery)
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::PropagationUnavailable));
}

#[tokio::test]
async fn a_pod_list_that_fails_is_unavailable() {
    let mut rig = fresh();
    rig.pods.failing = true;

    let error = rig
        .handler()
        .handle(GetPolicyStatusQuery)
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::PropagationUnavailable));
}

#[tokio::test]
async fn failing_storage_is_a_storage_error() {
    let mut rig = fresh();
    rig.epochs = FakePolicyEpochRepository::failing();
    let epoch_error = rig
        .handler()
        .handle(GetPolicyStatusQuery)
        .await
        .unwrap_err();
    let mut rig = fresh();
    rig.publication = FakePublicationReader::failing();
    let outbox_error = rig
        .handler()
        .handle(GetPolicyStatusQuery)
        .await
        .unwrap_err();

    assert!(matches!(epoch_error, IamError::Storage(_)));
    assert!(matches!(outbox_error, IamError::Storage(_)));
}
