//! `KrafkaUserEventSource`: `user.events.v1` read as a member of a consumer group (FR-18).
//!
//! The consumer speaks the KIP-848 group protocol with auto-commit off, so a record is committed
//! only when the application says it applied everything that the poll returned
//! ([`UserEventSource::commit`]), and a member that stops before that hands its records to another
//! member, which receives them again (at least once). A retriable error of a poll (the group
//! coordinator moved or is still loading) delivers nothing and the next poll tries again; any other
//! error closes the consumer, and the next poll opens a new one.
//!
//! Every record is decoded here, so nothing of the wire format of the User service leaves this
//! layer: a record that cannot be decoded reaches the application as a dead letter and never fails
//! a poll.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use iam_domain::{UserEventPosition, UserEventRecord, UserEventSource, UserEventSourceError};
use krafka::KrafkaError;
use krafka::consumer::{AutoOffsetReset, Consumer, ConsumerRecord, GroupProtocol, IsolationLevel};
use shared_domain::Clock;
use shared_logging::{Dependency, DependencyFailure, log_failure};

use super::krafka_cluster::{authenticated, builder};
use super::settings::KafkaSettings;
use super::user_event_wire::decode;

/// How long one poll waits for records.
const POLL_TIMEOUT: Duration = Duration::from_millis(500);

/// The topic and the group of the consumer, and the id it connects with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEventSettings {
    /// The topic of the User service events (`USER_EVENTS_TOPIC`).
    pub topic: String,
    /// The consumer group (`USER_EVENTS_CONSUMER_GROUP`).
    pub group: String,
    /// The client id, `iam-control-user-events-<pod-name>`.
    pub client_id: String,
}

/// Reads the User service events through one lazily opened consumer.
pub struct KrafkaUserEventSource {
    kafka: KafkaSettings,
    events: UserEventSettings,
    clock: Arc<dyn Clock>,
    consumer: Mutex<Option<Arc<Consumer>>>,
}

impl std::fmt::Debug for KrafkaUserEventSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KrafkaUserEventSource")
            .field("topic", &self.events.topic)
            .field("group", &self.events.group)
            .finish_non_exhaustive()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl KrafkaUserEventSource {
    /// A source of the topic of `events` over the connection of `kafka`, under the client id of
    /// `events`; nothing is opened until the first poll.
    #[must_use]
    pub fn new(kafka: &KafkaSettings, events: UserEventSettings, clock: Arc<dyn Clock>) -> Self {
        Self {
            kafka: KafkaSettings {
                client_id: events.client_id.clone(),
                ..kafka.clone()
            },
            events,
            clock,
            consumer: Mutex::new(None),
        }
    }

    /// The consumer that is open, if any.
    fn current(&self) -> Option<Arc<Consumer>> {
        locked(&self.consumer).clone()
    }

    async fn consumer(&self) -> Result<Arc<Consumer>, KrafkaError> {
        if let Some(consumer) = self.current() {
            return Ok(consumer);
        }
        let consumer = Arc::new(open_consumer(&self.kafka, &self.events).await?);
        *locked(&self.consumer) = Some(Arc::clone(&consumer));
        Ok(consumer)
    }

    /// Takes the cached consumer, if any, and closes it, so it is never dropped open.
    async fn release(&self) {
        let open = locked(&self.consumer).take();
        if let Some(consumer) = open {
            report_close(consumer.close().await);
        }
    }

    /// Closes the consumer after a poll that failed, so the next poll opens a new one.
    async fn release_after(&self, failed: bool) {
        if failed {
            self.release().await;
        }
    }

    async fn polled(&self) -> Result<Vec<UserEventRecord>, KrafkaError> {
        let consumer = self.consumer().await?;
        let records = consumer.poll(POLL_TIMEOUT).await;
        drop(consumer);
        let settled = settle(records, self.clock.now());
        self.release_after(settled.is_err()).await;
        settled
    }
}

/// The records of a poll, decoded; a retriable error delivers nothing.
fn settle(
    records: Result<Vec<ConsumerRecord>, KrafkaError>,
    now: SystemTime,
) -> Result<Vec<UserEventRecord>, KrafkaError> {
    match records {
        Ok(records) => Ok(records
            .iter()
            .map(|record| record_of(record, now))
            .collect()),
        Err(error) if error.is_retriable() => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Logs a consumer that did not close cleanly; it is closed either way.
fn report_close(closed: Result<(), KrafkaError>) {
    if let Err(error) = closed {
        log_unclosed(&error);
    }
}

fn source_error(error: KrafkaError) -> UserEventSourceError {
    UserEventSourceError(Box::new(error))
}

/// Joins the group as a member of the consumer group of `events` and subscribes to its topic.
async fn open_consumer(
    kafka: &KafkaSettings,
    events: &UserEventSettings,
) -> Result<Consumer, KrafkaError> {
    let connection = builder(kafka, authenticated(kafka)).connect().await?;
    let consumer = connection
        .consumer(events.group.clone())
        .group_protocol(GroupProtocol::Consumer)
        .isolation_level(IsolationLevel::ReadCommitted)
        .enable_auto_commit(false)
        .auto_offset_reset(AutoOffsetReset::Earliest)
        .build()
        .await?;
    consumer.subscribe([events.topic.as_str()]).await?;
    Ok(consumer)
}

/// The decoded record, with the position it was read at.
fn record_of(record: &ConsumerRecord, now: SystemTime) -> UserEventRecord {
    decode(
        record.value.as_deref(),
        UserEventPosition {
            topic: record.topic.to_string(),
            partition: record.partition,
            offset: record.offset,
        },
        now,
    )
}

fn log_unclosed(error: &KrafkaError) {
    let failure = DependencyFailure::caused_by("kafka.close", Dependency::MessageBroker, error);
    log_failure!(
        WARN,
        failure,
        "the reader of the user events did not close cleanly"
    );
}

#[async_trait::async_trait]
impl UserEventSource for KrafkaUserEventSource {
    async fn poll(&self) -> Result<Vec<UserEventRecord>, UserEventSourceError> {
        self.polled().await.map_err(source_error)
    }

    async fn close(&self) {
        self.release().await;
    }

    async fn commit(&self) -> Result<(), UserEventSourceError> {
        let Some(consumer) = self.current() else {
            return Ok(());
        };
        consumer.commit().await.map_err(source_error)
    }
}

#[cfg(test)]
mod tests;
