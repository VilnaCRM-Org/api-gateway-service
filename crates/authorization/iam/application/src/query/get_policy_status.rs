//! Reads how far the policy travelled: committed, published and applied by each gateway pod
//! (FR-82).
//!
//! The committed version and the log epoch come from the policy epoch row, the published version
//! and the age of the oldest unpublished outbox row from the outbox, the lag of the User service
//! consumer from Kafka, and each pod's applied version and proof age from the `/internal/freshness`
//! of the pods that the pod list names. A Kafka metadata read or a pod list that fails leaves the
//! status unreadable (503): a status with a missing part would look like a healthy one.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    GatewayPod, KafkaMetadataUnavailable, LogEpoch, PeerFreshnessReader, PeerObservation,
    PodListError, PodLister, PolicyEpochRepository, PolicyVersion, PublicationReader,
    PublishedHead, UserEventLagReader,
};
use shared_domain::{Clock, Query, QueryHandler};
use shared_logging::{Dependency, DependencyFailure, log_failure};

use crate::error::IamError;

/// How long the freshness of one pod may take to answer before the pod reports nothing.
pub const POD_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Asks for the policy status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GetPolicyStatusQuery;

/// What one gateway pod reported: its applied version and the age of its freshness proof, none
/// when the pod does not run a gateway container, has no address, or did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodPolicyState {
    /// The name of the pod.
    pub name: String,
    /// The policy version the pod publishes, none while it holds no snapshot or did not answer.
    pub applied_version: Option<PolicyVersion>,
    /// The age of the pod's freshness proof, none while it holds none or did not answer.
    pub proof_age: Option<Duration>,
}

/// The policy status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyStatus {
    /// The policy version of the system of record.
    pub committed_version: PolicyVersion,
    /// The newest version that Kafka acknowledged, with its offset; none while there is none.
    pub published: Option<PublishedHead>,
    /// The epoch of the policy log.
    pub log_epoch: LogEpoch,
    /// The age of the oldest outbox row that is not published; zero when every row is.
    pub outbox_age: Duration,
    /// How far the User service consumer is behind; zero when it is not behind.
    pub consumer_lag: Duration,
    /// The gateway pods, in the order of the pod list.
    pub pods: Vec<PodPolicyState>,
}

impl Query for GetPolicyStatusQuery {
    type Output = PolicyStatus;
    type Error = IamError;
    const NAME: &'static str = "GetPolicyStatusQuery";
}

/// The ports of [`GetPolicyStatusQueryHandler`].
#[derive(Debug, Clone)]
pub struct PolicyStatusPorts {
    /// The policy epoch row.
    pub epochs: Arc<dyn PolicyEpochRepository>,
    /// The publication state of the outbox.
    pub publication: Arc<dyn PublicationReader>,
    /// The gateway pods.
    pub pods: Arc<dyn PodLister>,
    /// The reading of `/internal/freshness` of one pod.
    pub freshness: Arc<dyn PeerFreshnessReader>,
    /// The lag of the User service consumer.
    pub user_events: Arc<dyn UserEventLagReader>,
    /// The clock the age of the outbox is counted on.
    pub clock: Arc<dyn Clock>,
}

/// Handles [`GetPolicyStatusQuery`].
#[derive(Debug)]
pub struct GetPolicyStatusQueryHandler {
    ports: PolicyStatusPorts,
}

impl GetPolicyStatusQueryHandler {
    /// A handler over `ports`.
    #[must_use]
    pub const fn new(ports: PolicyStatusPorts) -> Self {
        Self { ports }
    }

    async fn read(&self) -> Result<PolicyStatus, IamError> {
        let epoch = self.ports.epochs.current().await?;
        let publication = self.ports.publication.publication().await?;
        let consumer_lag = self
            .ports
            .user_events
            .lag()
            .await
            .map_err(|error| unreadable_lag(&error))?;
        let pods = self
            .ports
            .pods
            .list()
            .await
            .map_err(|error| unreadable_pods(&error))?;
        Ok(PolicyStatus {
            committed_version: epoch.version(),
            published: publication.head,
            log_epoch: epoch.log_epoch(),
            outbox_age: self.age_of(publication.oldest_unpublished_at),
            consumer_lag,
            pods: self.statuses(pods).await,
        })
    }

    /// How long ago `at` was; zero for none and for a time in the future.
    fn age_of(&self, at: Option<SystemTime>) -> Duration {
        at.map_or(Duration::ZERO, |at| {
            self.ports
                .clock
                .now()
                .duration_since(at)
                .unwrap_or(Duration::ZERO)
        })
    }

    /// The status of every pod, with the pods read at the same time.
    async fn statuses(&self, pods: Vec<GatewayPod>) -> Vec<PodPolicyState> {
        let reads: Vec<_> = pods
            .into_iter()
            .map(|pod| {
                let freshness = Arc::clone(&self.ports.freshness);
                let name = pod.name().to_owned();
                (name, tokio::spawn(observe(freshness, pod)))
            })
            .collect();
        let mut statuses = Vec::with_capacity(reads.len());
        for (name, read) in reads {
            let observation = read.await.ok().flatten();
            statuses.push(PodPolicyState {
                name,
                applied_version: observation.and_then(|observation| observation.version),
                proof_age: observation.and_then(|observation| observation.proof_age),
            });
        }
        statuses
    }
}

/// What the pod reports, none when no gateway container of it runs, it has no address, it does
/// not answer within [`POD_READ_TIMEOUT`] or its answer is unusable.
async fn observe(
    freshness: Arc<dyn PeerFreshnessReader>,
    pod: GatewayPod,
) -> Option<PeerObservation> {
    if !pod.needs_poll() {
        return None;
    }
    let endpoint = pod.endpoint()?;
    tokio::time::timeout(POD_READ_TIMEOUT, freshness.read(&endpoint))
        .await
        .ok()
        .flatten()
}

fn unreadable_lag(error: &KafkaMetadataUnavailable) -> IamError {
    let failure = DependencyFailure::caused_by("kafka.read_lag", Dependency::MessageBroker, error);
    log_failure!(
        WARN,
        failure,
        "the consumer lag of the User service events cannot be read"
    );
    IamError::PropagationUnavailable
}

fn unreadable_pods(error: &PodListError) -> IamError {
    let failure =
        DependencyFailure::caused_by("kubernetes.list_pods", Dependency::Kubernetes, error);
    log_failure!(
        WARN,
        failure,
        "the gateway pods cannot be listed for the policy status"
    );
    IamError::PropagationUnavailable
}

#[async_trait::async_trait]
impl QueryHandler<GetPolicyStatusQuery> for GetPolicyStatusQueryHandler {
    async fn handle(&self, _query: GetPolicyStatusQuery) -> Result<PolicyStatus, IamError> {
        self.read().await
    }
}

#[cfg(test)]
mod tests;
