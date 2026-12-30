//! `KrafkaTopicInspector`: reads the state topic and its cluster and judges them (FR-72).

use std::sync::{Arc, Mutex, PoisonError};

use iam_domain::{
    AllowEveryoneEvidence, ConfigGates, ConfigurationRules, ConfigurationVerdict,
    KafkaInspectionError, KafkaTopicInspector, TopicObservation,
};
use shared_domain::BoxError;
use shared_logging::{Dependency, DependencyFailure, log_failure};

use super::cluster::{ClusterConnector, ClusterReader, ProbeOutcome};
use super::krafka_cluster::KrafkaConnector;
use super::settings::KafkaSettings;

/// Logged once per check while the gates are relaxed.
const RELAXED_WARNING: &str = "KAFKA_CONFIG_GATES is relaxed: the replication factor, min.insync.replicas and the ACLs are not enforced";
/// Logged with the violations of a topic that fails its check.
const BROKEN_RULE_WARNING: &str = "the Kafka topic configuration breaks a rule";
/// Logged with the cause when the cluster does not answer the inspection.
const NOT_INSPECTED_WARNING: &str = "the Kafka cluster could not be inspected";

/// How many inspections use one connection. At the pace of the relay, one every 2.5 seconds, a new
/// login and a new TLS handshake come every two and a half minutes, so credentials or a
/// certificate that are no longer accepted stop the relay although its connection still works.
const INSPECTIONS_PER_CONNECTION: u32 = 60;

/// An open connection and how many more inspections it serves.
#[derive(Debug)]
struct OpenCluster {
    cluster: Arc<dyn ClusterReader>,
    left: u32,
}

/// Checks the configuration and the ACLs of the state topic.
///
/// The connection stays open between two inspections, because `iam-control` inspects every few
/// seconds and each new connection costs a TLS handshake and a login. Every inspection still asks
/// the cluster anew. One that fails drops the connection, so a cluster that was down is found
/// again as soon as it is back, and one connection serves a limited number of inspections. The
/// gateway, which inspects when it bootstraps only, keeps none. Under [`ConfigGates::Relaxed`]
/// every inspection logs a warning that names the relaxed gate.
#[derive(Debug)]
pub struct KrafkaTopicInspector {
    connector: Arc<dyn ClusterConnector>,
    topic: String,
    gates: ConfigGates,
    /// Whether the ACLs are read and judged: `iam-control` does, the gateway does not.
    acl_checks: bool,
    open: Mutex<Option<OpenCluster>>,
}

impl KrafkaTopicInspector {
    /// An inspector of the `POLICY_TOPIC` of `settings`, under its `KAFKA_CONFIG_GATES`; nothing
    /// is opened until the first inspection.
    #[must_use]
    pub fn new(settings: &KafkaSettings) -> Self {
        Self::with_connector(
            Arc::new(KrafkaConnector::new(settings.clone())),
            settings.policy_topic.clone(),
            settings.gates,
        )
    }

    /// An inspector for the gateway: it judges the topic under the `KAFKA_CONFIG_GATES` of
    /// `settings` and reads no ACL, which the principal `iam-gateway` may not do and which stay with
    /// `iam-control`.
    #[must_use]
    pub fn for_gateway(settings: &KafkaSettings) -> Self {
        Self {
            acl_checks: false,
            ..Self::new(settings)
        }
    }

    /// An inspector of `topic` that reads the cluster through `connector`.
    #[must_use]
    pub fn with_connector(
        connector: Arc<dyn ClusterConnector>,
        topic: String,
        gates: ConfigGates,
    ) -> Self {
        Self {
            connector,
            topic,
            gates,
            acl_checks: true,
            open: Mutex::new(None),
        }
    }

    /// Reads everything the rules of the gates need.
    async fn observe(&self, cluster: &dyn ClusterReader) -> Result<TopicObservation, BoxError> {
        let settings = cluster.topic_settings(&self.topic).await?;
        let layout = cluster.topic_layout(&self.topic).await?;
        let (writers, allow_everyone) = match (self.gates, self.acl_checks) {
            (ConfigGates::Enforce | ConfigGates::SingleBroker, true) => (
                cluster.topic_writers(&self.topic).await?,
                self.allow_everyone(cluster).await?,
            ),
            (ConfigGates::Enforce | ConfigGates::SingleBroker, false)
            | (ConfigGates::Relaxed, _) => (Vec::new(), None),
        };
        Ok(TopicObservation {
            cleanup_policy: settings.cleanup_policy,
            unclean_leader_election: settings.unclean_leader_election,
            min_insync_replicas: settings.min_insync_replicas,
            message_timestamp_type: settings.message_timestamp_type,
            partition_count: layout.partitions,
            replication_factor: layout.replication_factor,
            writers,
            allow_everyone,
        })
    }

    /// `allow.everyone.if.no.acl.found` from the broker, or from the negative probe when the
    /// broker does not return it.
    async fn allow_everyone(
        &self,
        cluster: &dyn ClusterReader,
    ) -> Result<Option<AllowEveryoneEvidence>, BoxError> {
        if let Some(value) = cluster.allow_everyone().await? {
            return Ok(Some(AllowEveryoneEvidence::Read(value)));
        }
        // Without evidence the gate fails closed: the rules judge `None` as not checked.
        Ok(
            match cluster.probe_principal_without_acl(&self.topic).await? {
                ProbeOutcome::Refused => Some(AllowEveryoneEvidence::ProbeRefused),
                ProbeOutcome::Answered => Some(AllowEveryoneEvidence::ProbeAnswered),
                ProbeOutcome::NotChecked => None,
            },
        )
    }

    /// The open connection to the cluster, or a new one.
    async fn cluster(&self) -> Result<Arc<dyn ClusterReader>, BoxError> {
        if let Some(cluster) = self.reused() {
            return Ok(cluster);
        }
        let cluster = self.connector.connect().await?;
        if self.acl_checks {
            *self.open() = Some(OpenCluster {
                cluster: Arc::clone(&cluster),
                left: INSPECTIONS_PER_CONNECTION - 1,
            });
        }
        Ok(cluster)
    }

    /// The open connection, unless it has served all its inspections.
    fn reused(&self) -> Option<Arc<dyn ClusterReader>> {
        let mut open = self.open();
        let kept = open.as_mut()?;
        let left = kept.left.checked_sub(1);
        let cluster = left.map(|left| {
            kept.left = left;
            Arc::clone(&kept.cluster)
        });
        if cluster.is_none() {
            *open = None;
        }
        drop(open);
        cluster
    }

    fn open(&self) -> std::sync::MutexGuard<'_, Option<OpenCluster>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn verdict(&self) -> Result<ConfigurationVerdict, BoxError> {
        let cluster = self.cluster().await?;
        let observed = self.observe(cluster.as_ref()).await;
        if observed.is_err() {
            *self.open() = None;
        }
        let observation = observed?;
        let verdict = ConfigurationRules::new(self.gates).evaluate(&observation);
        Ok(if self.acl_checks {
            verdict
        } else {
            verdict.without_acl_rules()
        })
    }

    fn log(&self, verdict: &ConfigurationVerdict) {
        if self.gates == ConfigGates::Relaxed {
            self.warn_relaxed();
        }
        if !verdict.passed() {
            self.warn_violations(verdict);
        }
    }

    fn warn_relaxed(&self) {
        let gates = self.gates.identifier();
        let topic = &self.topic;
        tracing::warn!(%topic, gates, "{RELAXED_WARNING}");
    }

    fn warn_violations(&self, verdict: &ConfigurationVerdict) {
        let violations = verdict.describe();
        let topic = &self.topic;
        tracing::warn!(%topic, %violations, "{BROKEN_RULE_WARNING}");
    }

    async fn inspect_topic(&self) -> Result<ConfigurationVerdict, KafkaInspectionError> {
        let verdict = self.verdict().await.map_err(|error| {
            let failure = DependencyFailure::caused_by(
                "kafka.inspect_topics",
                Dependency::MessageBroker,
                error.as_ref(),
            );
            log_failure!(WARN, failure, NOT_INSPECTED_WARNING; topic = %self.topic);
            KafkaInspectionError::Unavailable(error)
        })?;
        self.log(&verdict);
        Ok(verdict)
    }
}

#[async_trait::async_trait]
impl KafkaTopicInspector for KrafkaTopicInspector {
    async fn inspect(&self) -> Result<ConfigurationVerdict, KafkaInspectionError> {
        self.inspect_topic().await
    }
}

#[cfg(test)]
mod tests;
