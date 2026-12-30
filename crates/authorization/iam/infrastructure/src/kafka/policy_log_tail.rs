//! `KrafkaPolicyLogTail`: bounded reads of the state topic with krafka (FR-77).
//!
//! The reader is a consumer without a group that assigns partition 0 by hand and reads
//! `read_committed`, so a record of a transaction that did not commit is never seen. It never
//! commits an offset. Every read seeks to its own start, polls until the end of the range or the
//! request timeout, and returns at most [`TAIL_READ_LIMIT`] records.
//!
//! The same adapter serves the bootstrap of a gateway pod (Story 9.3): [`KrafkaPolicyLogTail::bootstrap`]
//! opens it under the principal `iam-gateway-bootstrap` with the client id of the same name, it
//! never resets an offset by itself, and [`PolicyBootstrapLog`] returns the records with their
//! whole framing.
//!
//! Story 9.4 adds the tail mode of the gateway: [`KrafkaPolicyLogTail::tail`] opens the reader
//! under the principal `iam-gateway` with `fetch.min.bytes` 1 and `KAFKA_FETCH_MAX_WAIT`, the
//! position is kept by the caller and every [`PolicyTailLog::poll`] reseeks to it when the consumer
//! is not there (after a reconnect, or when the watermark moved while the tail was idle).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iam_domain::{
    FramedRecord, LogEpoch, PolicyBootstrapLog, PolicyDigestValue, PolicyLogTail,
    PolicyLogTailError, PolicyTailLog, PolicyVersion, RelayEpoch, STATE_PARTITION, StateKey,
    TAIL_READ_LIMIT, TailBatch, TailRecord, TimedRecord, VersionedRecord,
};
use krafka::consumer::{AutoOffsetReset, Consumer, ConsumerRecord, IsolationLevel};
use krafka::{KrafkaError, TimestampType};
use shared_domain::BoxError;
use shared_logging::{Dependency, DependencyFailure, log_failure};

use super::krafka_cluster::{authenticated, builder};
use super::settings::KafkaSettings;

/// How long one poll waits for records.
const POLL_TIMEOUT: Duration = Duration::from_millis(200);

/// The reads did not reach the end of the range before the request timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the state topic did not deliver the range before the request timeout")]
struct ReadTimedOut;

/// Reads the state topic through one lazily opened consumer.
///
/// A failed read drops the consumer, so the next read opens a new one.
pub struct KrafkaPolicyLogTail {
    settings: KafkaSettings,
    reset: AutoOffsetReset,
    /// `KAFKA_FETCH_MAX_WAIT` in tail mode; `None` for the bounded reads.
    fetch_wait: Option<Duration>,
    consumer: Mutex<Option<Arc<Consumer>>>,
    /// The tail position and the consumer position of the last idle poll that proved the log
    /// between them holds no record; the consumer may stay ahead of the caller's position only
    /// there.
    idle_proven: Mutex<Option<(i64, i64)>>,
}

impl std::fmt::Debug for KrafkaPolicyLogTail {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KrafkaPolicyLogTail")
            .field("topic", &self.settings.policy_topic)
            .finish_non_exhaustive()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl KrafkaPolicyLogTail {
    /// A reader of the state topic of `settings`; nothing is opened until the first read.
    #[must_use]
    pub const fn new(settings: KafkaSettings) -> Self {
        Self {
            settings,
            reset: AutoOffsetReset::Earliest,
            fetch_wait: None,
            consumer: Mutex::new(None),
            idle_proven: Mutex::new(None),
        }
    }

    /// A reader for the bootstrap of a gateway pod. `settings` carry the bootstrap principal (see
    /// [`KafkaSettings::bootstrap_principal`]); the reader assigns partition 0, reads
    /// `read_committed` and never resets an offset by itself: every read seeks to its own start.
    #[must_use]
    pub const fn bootstrap(settings: KafkaSettings) -> Self {
        Self {
            settings,
            reset: AutoOffsetReset::None,
            fetch_wait: None,
            consumer: Mutex::new(None),
            idle_proven: Mutex::new(None),
        }
    }

    /// A reader that follows the state topic in tail mode. `settings` carry the principal
    /// `iam-gateway` and the client id `iam-gateway-<pod-name>`; the reader fetches with
    /// `fetch.min.bytes` 1 and `fetch_max_wait` (`KAFKA_FETCH_MAX_WAIT`) and never resets an offset
    /// by itself: a position outside the partition is reported to the caller, which rebootstraps.
    #[must_use]
    pub const fn tail(settings: KafkaSettings, fetch_max_wait: Duration) -> Self {
        Self {
            settings,
            reset: AutoOffsetReset::None,
            fetch_wait: Some(fetch_max_wait),
            consumer: Mutex::new(None),
            idle_proven: Mutex::new(None),
        }
    }

    async fn consumer(&self) -> Result<Arc<Consumer>, KrafkaError> {
        let open = locked(&self.consumer).clone();
        if let Some(consumer) = open {
            return Ok(consumer);
        }
        let consumer = Arc::new(open_consumer(&self.settings, self.reset, self.fetch_wait).await?);
        *locked(&self.consumer) = Some(Arc::clone(&consumer));
        Ok(consumer)
    }

    /// Takes the cached consumer, if any, and closes it, so it is never dropped open.
    async fn release(&self) {
        *locked(&self.idle_proven) = None;
        let open = locked(&self.consumer).take();
        if let Some(consumer) = open {
            report_close(consumer.close().await);
        }
    }

    async fn checked_watermark(&self) -> Result<i64, PolicyLogTailError> {
        let read = self.high_watermark().await;
        if read.is_err() {
            self.release().await;
        }
        read.map_err(unavailable)
    }

    async fn high_watermark(&self) -> Result<i64, BoxError> {
        let consumer = self.consumer().await?;
        let (_low, high) = consumer
            .fetch_watermarks(&self.settings.policy_topic, STATE_PARTITION)
            .await?;
        drop(consumer);
        Ok(high)
    }

    async fn range(&self, from: i64, up_to: i64) -> Result<Vec<TailRecord>, PolicyLogTailError> {
        self.converted(from, up_to, record_of).await
    }

    /// The records of `from..up_to` converted by `convert`; a failed read drops the consumer.
    async fn converted<T>(
        &self,
        from: i64,
        up_to: i64,
        convert: Convert<T>,
    ) -> Result<Vec<T>, PolicyLogTailError> {
        let read = self.collect(from, up_to, convert).await;
        if read.is_err() {
            self.release().await;
        }
        read
    }

    /// The records of `from..min(up_to, watermark)`, at most [`TAIL_READ_LIMIT`].
    async fn collect<T>(
        &self,
        from: i64,
        up_to: i64,
        convert: Convert<T>,
    ) -> Result<Vec<T>, PolicyLogTailError> {
        let end = up_to.min(self.high_watermark().await.map_err(unavailable)?);
        if from >= end {
            return Ok(Vec::new());
        }
        let consumer = self.consumer().await.map_err(into_unavailable)?;
        consumer
            .seek(&self.settings.policy_topic, STATE_PARTITION, from)
            .await
            .map_err(into_unavailable)?;
        let mut records = Vec::new();
        let mut done = false;
        let mut polls = polls_within(self.settings.request_timeout);
        while !done && polls > 0 {
            polls = polls.saturating_sub(1);
            let polled = consumer
                .poll(POLL_TIMEOUT)
                .await
                .map_err(into_unavailable)?;
            take_converted(&mut records, polled, (from, end), convert)?;
            let position = consumer
                .position(&self.settings.policy_topic, STATE_PARTITION)
                .await;
            done = finished(records.len(), position, end);
        }
        drop(consumer);
        completed(records, done)
    }

    /// The partition bounds: the first offset it holds and the last stable offset.
    async fn bounds(&self) -> Result<(i64, i64), BoxError> {
        let consumer = self.consumer().await?;
        let bounds = consumer
            .fetch_watermarks(&self.settings.policy_topic, STATE_PARTITION)
            .await?;
        drop(consumer);
        Ok(bounds)
    }

    /// One poll of the tail from `position`: the failure of a poll drops the consumer, and a
    /// failure that comes from a position outside the partition is an empty batch that carries the
    /// bounds, so that the caller can fence.
    async fn tail_poll(&self, position: i64) -> Result<TailBatch, PolicyLogTailError> {
        match self.tail_attempt(position).await {
            Ok(batch) => Ok(batch),
            Err(error) => {
                self.release().await;
                self.outside_partition(position, error).await
            }
        }
    }

    async fn outside_partition(
        &self,
        position: i64,
        error: PolicyLogTailError,
    ) -> Result<TailBatch, PolicyLogTailError> {
        if matches!(error, PolicyLogTailError::Malformed { .. }) {
            return Err(error);
        }
        match self.bounds().await {
            Ok((low, high)) if position < low || position > high => Ok(TailBatch {
                records: Vec::new(),
                low,
                high,
                idle_consistent: false,
            }),
            // log-policy: the first error is returned, and the bounds fail for the same reason
            _ => {
                self.release().await;
                Err(error)
            }
        }
    }

    /// Seeks the consumer to `position` unless it already reads from there.
    async fn align(&self, position: i64) -> Result<(), PolicyLogTailError> {
        let consumer = self.consumer().await.map_err(into_unavailable)?;
        let held = consumer
            .position(&self.settings.policy_topic, STATE_PARTITION)
            .await;
        drop(consumer);
        let proven = *locked(&self.idle_proven);
        self.seek_if(!at_position(held, position, proven), position)
            .await
    }

    /// Seeks the consumer to `position` when `wanted`.
    async fn seek_if(&self, wanted: bool, position: i64) -> Result<(), PolicyLogTailError> {
        if !wanted {
            return Ok(());
        }
        let consumer = self.consumer().await.map_err(into_unavailable)?;
        consumer
            .seek(&self.settings.policy_topic, STATE_PARTITION, position)
            .await
            .map_err(into_unavailable)
    }

    async fn tail_attempt(&self, position: i64) -> Result<TailBatch, PolicyLogTailError> {
        let consumer = self.consumer().await.map_err(into_unavailable)?;
        let topic = &self.settings.policy_topic;
        self.align(position).await?;
        let wait = self
            .fetch_wait
            .unwrap_or(POLL_TIMEOUT)
            .saturating_add(POLL_TIMEOUT);
        let polled = consumer.poll(wait).await.map_err(into_unavailable)?;
        let mut records = Vec::new();
        for record in polled.iter().filter(|record| record.offset >= position) {
            records.push(timed_of(record)?);
        }
        records.truncate(TAIL_READ_LIMIT);
        if let Some(last) = records.last() {
            let high = last.framed.offset.saturating_add(1);
            drop(consumer);
            return Ok(TailBatch {
                records,
                low: position.min(high),
                high,
                idle_consistent: false,
            });
        }
        let after = consumer.position(topic, STATE_PARTITION).await;
        drop(consumer);
        self.idle_bounds(position, after).await
    }

    /// The bounds of an idle tail. The batch is a proof that the log up to `high` holds no record
    /// only when the consumer read from `position` and its position `after` the empty poll reached
    /// `high`; otherwise a watermark above the position means the consumer missed records, so it
    /// seeks to the position again.
    async fn idle_bounds(
        &self,
        position: i64,
        after: Option<i64>,
    ) -> Result<TailBatch, PolicyLogTailError> {
        let (low, high) = self.bounds().await.map_err(unavailable)?;
        let reached = after.filter(|held| *held >= high);
        let idle_consistent = reached.is_some();
        *locked(&self.idle_proven) = reached.map(|held| (position, held));
        self.seek_if(
            missed_records(position, (low, high), idle_consistent),
            position,
        )
        .await?;
        Ok(TailBatch {
            records: Vec::new(),
            low,
            high,
            idle_consistent,
        })
    }
}

/// Whether the consumer, at `held`, reads exactly from the tail `position`: it is there, or it is
/// ahead only by what the last idle poll proved holds no record (`proven` is that poll's position
/// and consumer position). A consumer anywhere else must seek.
const fn at_position(held: Option<i64>, position: i64, proven: Option<(i64, i64)>) -> bool {
    match (held, proven) {
        (Some(held), _) if held == position => true,
        (Some(held), Some((from, through))) => from == position && held == through,
        _ => false,
    }
}

/// Whether an idle poll at `position` over the bounds `low..high` missed records: the watermark
/// lies above the position, which the partition still holds, and the consumer did not read up to
/// it.
const fn missed_records(position: i64, bounds: (i64, i64), idle_consistent: bool) -> bool {
    let (low, high) = bounds;
    high > position && position >= low && !idle_consistent
}

/// Logs a consumer that did not close cleanly; it is closed either way.
fn report_close(closed: Result<(), KrafkaError>) {
    if let Err(error) = closed {
        log_unclosed(&error);
    }
}

fn log_unclosed(error: &KrafkaError) {
    let failure = DependencyFailure::caused_by("kafka.close", Dependency::MessageBroker, error);
    log_failure!(
        WARN,
        failure,
        "the reader of the state topic did not close cleanly"
    );
}

/// The records of a finished read, at most [`TAIL_READ_LIMIT`]; a read that did not finish within
/// the request timeout is unavailable.
fn completed<T>(mut records: Vec<T>, done: bool) -> Result<Vec<T>, PolicyLogTailError> {
    if !done {
        return Err(unavailable(Box::new(ReadTimedOut)));
    }
    records.truncate(TAIL_READ_LIMIT);
    Ok(records)
}

/// How many polls fit into `timeout`: at least one.
fn polls_within(timeout: Duration) -> u128 {
    timeout
        .as_millis()
        .checked_div(POLL_TIMEOUT.as_millis())
        .map_or(1, |polls| polls.max(1))
}

/// Whether the read has what it was asked for: the limit, or a consumer that is past the range
/// (transaction markers and compacted offsets hold no record, so the position, not the last
/// record, tells that the end was reached).
fn finished(count: usize, position: Option<i64>, end: i64) -> bool {
    count >= TAIL_READ_LIMIT || position.is_some_and(|next| next >= end)
}

/// How a consumed record becomes the record a port returns.
type Convert<T> = fn(&ConsumerRecord) -> Result<T, PolicyLogTailError>;

/// Adds the records of `polled` that lie in `range`, converted, to `records`.
fn take_converted<T>(
    records: &mut Vec<T>,
    polled: Vec<ConsumerRecord>,
    range: (i64, i64),
    convert: Convert<T>,
) -> Result<(), PolicyLogTailError> {
    let (from, end) = range;
    for record in polled {
        if record.offset >= from && record.offset < end {
            records.push(convert(&record)?);
        }
    }
    Ok(())
}

async fn open_consumer(
    settings: &KafkaSettings,
    reset: AutoOffsetReset,
    fetch_wait: Option<Duration>,
) -> Result<Consumer, KrafkaError> {
    let kafka = builder(settings, authenticated(settings)).connect().await?;
    let configured = kafka
        .consumer_without_group()
        .isolation_level(IsolationLevel::ReadCommitted)
        .auto_offset_reset(reset)
        .enable_auto_commit(false)
        .max_poll_records(TAIL_READ_LIMIT);
    let consumer = match fetch_wait {
        Some(wait) => configured.fetch_min_bytes(1).fetch_max_wait(wait),
        None => configured,
    }
    .build()
    .await?;
    consumer
        .assign(&settings.policy_topic, vec![STATE_PARTITION])
        .await?;
    Ok(consumer)
}

/// The tail record of a consumed record.
///
/// # Errors
///
/// [`PolicyLogTailError::Malformed`] when the record has no key or a key or value that is not
/// UTF-8, or lacks `iam-version` or `iam-relay-epoch` or carries a value that is not a
/// non-negative number.
pub(super) fn record_of(record: &ConsumerRecord) -> Result<TailRecord, PolicyLogTailError> {
    let malformed = || PolicyLogTailError::Malformed {
        offset: record.offset,
    };
    let key = record.key_str().ok_or_else(malformed)?.to_owned();
    let payload = match &record.value {
        Some(_) => Some(record.value_str().ok_or_else(malformed)?.to_owned()),
        None => None,
    };
    let number = |name: &str| -> Option<i64> { record.headers.get_str(name)?.parse().ok() };
    let version = number("iam-version")
        .and_then(|value| PolicyVersion::new(value).ok())
        .ok_or_else(malformed)?;
    let relay_epoch = number("iam-relay-epoch")
        .and_then(|value| RelayEpoch::new(value).ok())
        .ok_or_else(malformed)?;
    Ok(TailRecord {
        offset: record.offset,
        key,
        payload,
        version,
        relay_epoch,
    })
}

/// The framed record of a consumed record: the tail record and the headers that frame its version.
///
/// # Errors
///
/// [`PolicyLogTailError::Malformed`] for a record that is malformed as a tail record, whose key is
/// not a state key, or that lacks `iam-seq`, `iam-count`, `iam-digest-after` or `iam-log-epoch` or
/// carries a value of them that does not parse.
pub(super) fn framed_of(record: &ConsumerRecord) -> Result<FramedRecord, PolicyLogTailError> {
    let tail = record_of(record)?;
    let malformed = || PolicyLogTailError::Malformed {
        offset: record.offset,
    };
    let key = StateKey::parse(&tail.key).map_err(|_invalid| malformed())?;
    let count = |name: &str| -> Option<u32> { record.headers.get_str(name)?.parse().ok() };
    let digest_after = record
        .headers
        .get_str("iam-digest-after")
        .and_then(|hex| PolicyDigestValue::from_hex(hex).ok());
    let log_epoch = record
        .headers
        .get_str("iam-log-epoch")
        .and_then(|text| text.parse().ok())
        .and_then(|value| LogEpoch::new(value).ok());
    Ok(FramedRecord {
        offset: tail.offset,
        record: VersionedRecord {
            key,
            payload: tail.payload,
            version: tail.version,
            seq: count("iam-seq").ok_or_else(malformed)?,
            count: count("iam-count").ok_or_else(malformed)?,
            digest_after: digest_after.ok_or_else(malformed)?,
            log_epoch: log_epoch.ok_or_else(malformed)?,
            relay_epoch: tail.relay_epoch,
        },
    })
}

/// The timed record of a consumed record: the framed record and the broker append time, when the
/// topic stamps one.
///
/// # Errors
///
/// The errors of [`framed_of`].
pub(super) fn timed_of(record: &ConsumerRecord) -> Result<TimedRecord, PolicyLogTailError> {
    let framed = framed_of(record)?;
    let appended_at_ms =
        matches!(record.timestamp_type, TimestampType::LogAppendTime).then_some(record.timestamp);
    Ok(TimedRecord {
        framed,
        appended_at_ms,
    })
}

fn unavailable(error: BoxError) -> PolicyLogTailError {
    PolicyLogTailError::Unavailable(error)
}

fn into_unavailable(error: KrafkaError) -> PolicyLogTailError {
    PolicyLogTailError::Unavailable(Box::new(error))
}

#[async_trait::async_trait]
impl PolicyLogTail for KrafkaPolicyLogTail {
    async fn watermark(&self) -> Result<i64, PolicyLogTailError> {
        self.checked_watermark().await
    }

    async fn read_range(
        &self,
        from: i64,
        up_to: i64,
    ) -> Result<Vec<TailRecord>, PolicyLogTailError> {
        self.range(from, up_to).await
    }

    async fn read_at(&self, offset: i64) -> Result<Option<TailRecord>, PolicyLogTailError> {
        let records = self.range(offset, offset.saturating_add(1)).await?;
        Ok(records.into_iter().find(|record| record.offset == offset))
    }

    async fn close(&self) {
        self.release().await;
    }
}

#[async_trait::async_trait]
impl PolicyBootstrapLog for KrafkaPolicyLogTail {
    async fn stable_end(&self) -> Result<i64, PolicyLogTailError> {
        self.checked_watermark().await
    }

    async fn read_framed(
        &self,
        from: i64,
        up_to: i64,
    ) -> Result<Vec<FramedRecord>, PolicyLogTailError> {
        self.converted(from, up_to, framed_of).await
    }

    async fn close(&self) {
        self.release().await;
    }
}

#[async_trait::async_trait]
impl PolicyTailLog for KrafkaPolicyLogTail {
    async fn poll(&self, position: i64) -> Result<TailBatch, PolicyLogTailError> {
        self.tail_poll(position).await
    }

    async fn close(&self) {
        self.release().await;
    }
}

#[cfg(test)]
mod tests;
