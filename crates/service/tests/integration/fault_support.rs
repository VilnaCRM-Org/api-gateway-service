//! What the fault-injection suites of Story 16.3 share: the outbox relay over doubles, run one
//! batch at a time.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_application::{OutboxRelay, OutboxRelayPorts, OutboxRelaySettings, SingletonWork as _};
use iam_domain::{
    LeaderBatch, LogEpoch, OutboxKind, OutboxRow, PolicyDigestValue, PolicyVersion,
    RepositoryError, TopicAheadState,
};
use shared_domain::{BoxError, Uuid};
use test_support::clock::ManualClock;
use test_support::outbox_store::FakeOutboxStore;
use test_support::policy_log_producer::FakePolicyLogProducer;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::watch;

/// A batch that holds no transaction and reports a topic that is not ahead of PostgreSQL.
#[derive(Debug, Default)]
pub(crate) struct NullBatch;

#[async_trait::async_trait]
impl LeaderBatch for NullBatch {
    async fn record_run(&mut self, _at: SystemTime) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn write_topic_ahead(
        &mut self,
        _held: bool,
        _at: SystemTime,
    ) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn read_topic_ahead(
        &mut self,
        _checker: &str,
    ) -> Result<TopicAheadState, RepositoryError> {
        Ok(TopicAheadState::default())
    }

    async fn commit(self: Box<Self>) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), RepositoryError> {
        Ok(())
    }
}

/// An unpublished state row `number` of the state topic.
pub(crate) fn outbox_row(number: u32) -> OutboxRow {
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

/// The relay over `ports`, with a clock that stands still.
pub(crate) fn relay_over(ports: OutboxRelayPorts) -> OutboxRelay {
    let clock = Arc::new(ManualClock::at(
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_hours(500_000))
            .unwrap(),
    ));
    OutboxRelay::new(
        ports,
        clock,
        OutboxRelaySettings::default(),
        Arc::new(watch::channel(false).0),
    )
}

/// The relay and its doubles, whose faults a test injects.
pub(crate) struct Rig {
    pub(crate) relay: OutboxRelay,
    pub(crate) store: Arc<FakeOutboxStore>,
    pub(crate) producer: Arc<FakePolicyLogProducer>,
}

impl Rig {
    pub(crate) fn new(
        store: FakeOutboxStore,
        producer: FakePolicyLogProducer,
        inspector: FakeTopicInspector,
    ) -> Self {
        let store = Arc::new(store);
        let producer = Arc::new(producer);
        let relay = relay_over(OutboxRelayPorts {
            store: Arc::<FakeOutboxStore>::clone(&store),
            producer: Arc::<FakePolicyLogProducer>::clone(&producer),
            inspector: Arc::new(inspector),
        });
        Self {
            relay,
            store,
            producer,
        }
    }

    /// One batch of the relay.
    pub(crate) async fn batch(&self) -> Result<(), BoxError> {
        self.relay.run(&mut NullBatch).await
    }
}
