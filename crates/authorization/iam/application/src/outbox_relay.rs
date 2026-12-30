//! The `OutboxRelay` singleton that publishes the outbox to Kafka (FR-46, FR-47, NFR-26).
//!
//! It publishes every row in `(policy_version, seq)` order inside a batch fenced by the advisory
//! lock. The check of the topic configuration and the deletion of what it published a week ago run
//! beside the batches, in [`RelayInspection`] and [`RelayCleanup`] (story 1.3 of #23), so a row
//! committed while either runs is still published at the next wake-up.
//!
//! One relay leads the fleet. A replica that starts to lead takes the relay over: it increments
//! `iam_policy_epoch.relay_epoch`, publishes the latest state of every key again under the new
//! epoch and only then continues with the unpublished rows. A takeover whose republication failed
//! is finished under the same epoch by the next batch, as long as no other relay took over since,
//! so the epoch rises once per real change of leader.
//!
//! Every record carries the epoch in its `iam-relay-epoch` header, and the marks of a leader that
//! was replaced are refused, so a zombie relay's late batch can neither win a key nor mark a row.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use iam_domain::{
    KafkaTopicInspector, LeaderBatch, OutboxRow, OutboxStore, PolicyLogError, PolicyLogProducer,
    PolicyLogRecord, PublishedRow, RelayEpoch, RelayTakeover, RepositoryError, SingletonLeadership,
    SingletonTask,
};
use shared_domain::{BoxError, Clock};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::sync::{Notify, watch};

use crate::anti_entropy::{AntiEntropyChecker, CheckRequest, TopicAheadHold};
use crate::singleton_loop::{SingletonInterval, SingletonLoop, SingletonWork};

/// How long a published row stays in the outbox.
pub const PUBLISHED_RETENTION: Duration = Duration::from_hours(168);

/// How often a leader that found nothing to do asks the database again.
pub const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How often the leader reads the age of the oldest unpublished row for its metric.
pub const BACKLOG_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// The settings of the relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxRelaySettings {
    /// The most rows that one batch publishes; at least 1.
    pub batch_size: u32,
    /// How long a published row stays in the outbox before the cleanup deletes it.
    pub retention: Duration,
    /// How often the cleanup runs.
    pub cleanup_every: Duration,
    /// The most rows that one statement of the cleanup deletes; at least 1.
    pub cleanup_chunk: u32,
    /// How long a verdict on the topic configuration is trusted before the cluster is asked again.
    pub verdict_ttl: Duration,
}

impl Default for OutboxRelaySettings {
    /// 500 rows per batch, a week of retention, a cleanup of at most 5,000 rows per statement every
    /// minute, and a configuration verdict trusted for 5 seconds.
    fn default() -> Self {
        Self {
            batch_size: 500,
            retention: PUBLISHED_RETENTION,
            cleanup_every: Duration::from_mins(1),
            cleanup_chunk: 5_000,
            verdict_ttl: Duration::from_secs(5),
        }
    }
}

/// The ports the relay works through.
#[derive(Debug, Clone)]
pub struct OutboxRelayPorts {
    /// The outbox that is drained.
    pub store: Arc<dyn OutboxStore>,
    /// The producer that appends the records to Kafka.
    pub producer: Arc<dyn PolicyLogProducer>,
    /// The check of the configuration of the topics, consulted before anything is published.
    pub inspector: Arc<dyn KafkaTopicInspector>,
}

/// A producer acknowledged fewer records than it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the producer acknowledged {acknowledged} of {sent} records")]
pub struct IncompleteAcknowledgement {
    /// The number of records that were sent.
    pub sent: usize,
    /// The number of offsets that came back.
    pub acknowledged: usize,
}

/// When the configuration of the topics was last judged, and how.
#[derive(Debug, Clone, Copy)]
struct Judgement {
    at: SystemTime,
    allowed: bool,
}

/// The last verdict on the configuration of the topics, shared by the relay, which trusts it for
/// `verdict_ttl`, and the [`RelayInspection`] task, which renews it before it expires.
#[derive(Debug, Default)]
pub struct TopicVerdict {
    judgement: Mutex<Option<Judgement>>,
}

impl TopicVerdict {
    /// The verdict at `now` while it is younger than `ttl`.
    fn recent(&self, now: SystemTime, ttl: Duration) -> Option<bool> {
        let judgement = (*locked(&self.judgement))?;
        let age = now.duration_since(judgement.at).ok()?;
        (age < ttl).then_some(judgement.allowed)
    }

    fn record(&self, at: SystemTime, allowed: bool) {
        *locked(&self.judgement) = Some(Judgement { at, allowed });
    }
}

/// Asks the cluster about the configuration of the topics at `now` and keeps the answer in
/// `verdict`.
async fn judge(
    inspector: &dyn KafkaTopicInspector,
    verdict: &TopicVerdict,
    now: SystemTime,
) -> Result<bool, BoxError> {
    let inspected = inspector.inspect().await?;
    let allowed = inspected.passed();
    if !allowed {
        log_misconfiguration(&inspected.describe());
    }
    verdict.record(now, allowed);
    Ok(allowed)
}

/// A takeover whose epoch is incremented and whose republication is not yet done.
#[derive(Debug, Clone)]
struct Takeover {
    epoch: RelayEpoch,
    republish: Vec<OutboxRow>,
}

impl From<RelayTakeover> for Takeover {
    fn from(takeover: RelayTakeover) -> Self {
        Self {
            epoch: takeover.epoch,
            republish: takeover.republish,
        }
    }
}

/// The relay task: dispatches one fenced batch per poll.
#[derive(Debug)]
pub struct OutboxRelay {
    ports: OutboxRelayPorts,
    clock: Arc<dyn Clock>,
    settings: OutboxRelaySettings,
    held: Mutex<Option<RelayEpoch>>,
    unfinished: Mutex<Option<Takeover>>,
    judged: Arc<TopicVerdict>,
    sampled: Mutex<Option<SystemTime>>,
    leading: Arc<watch::Sender<bool>>,
    hold: Option<Arc<TopicAheadHold>>,
    check_request: Option<Arc<CheckRequest>>,
    /// The number of completed anti-entropy checks when this replica first led after it took
    /// leadership; a check has completed since then once the count is above it.
    checks_at_leadership: Mutex<Option<u64>>,
}

fn log_misconfiguration(violations: &str) {
    let message = "the Kafka topics are misconfigured: nothing is published";
    let failure = DependencyFailure::of_kind(
        "kafka.check_topics",
        Dependency::MessageBroker,
        ErrorKind::Configuration,
    );
    log_failure!(ERROR, failure, message; violations);
}

fn log_held_back() {
    let message = "the state topic is ahead of PostgreSQL, or no anti-entropy check has completed since this \
         replica took leadership: nothing is published";
    tracing::warn!("{message}");
}

fn log_takeover(epoch: RelayEpoch) {
    tracing::info!(epoch = epoch.value(), "the relay took over");
}

/// The metric event `outbox_oldest_unpublished_seconds`: how long the oldest row has waited.
fn log_oldest_unpublished(seconds: f64) {
    let metric = "outbox_oldest_unpublished_seconds";
    tracing::debug!(target: "metrics", metric, seconds);
}

fn log_backlog_unreadable(error: &RepositoryError) {
    let failure = DependencyFailure::caused_by("outbox.read_backlog", Dependency::Database, error);
    log_failure!(
        WARN,
        failure,
        "the age of the oldest unpublished outbox row cannot be read"
    );
}

/// The metric event `relay_published_offset`: the highest offset of the batch that was marked.
fn log_published_offset(published: &[PublishedRow]) {
    if let Some(offset) = published.iter().map(|row| row.offset).max() {
        emit_published_offset(offset);
    }
}

fn emit_published_offset(offset: i64) {
    tracing::debug!(target: "metrics", metric = "relay_published_offset", offset);
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl OutboxRelay {
    /// The task: its name in the log and in `iam_task_state`, and the constant that the advisory
    /// lock of its batches is taken on.
    pub const TASK: SingletonTask = SingletonTask::new("outbox-relay", 7_004);

    /// The constant of the lease that keeps the relay on one replica across its batches (FR-6 of
    /// #23); the leadership of the relay takes it as a session lock next to the lock of [`TASK`].
    ///
    /// [`TASK`]: Self::TASK
    pub const LEASE_KEY: i64 = 7_005;

    /// A relay over `ports`. `leading` tells the listener of the wake-up whether this replica
    /// leads: `true` while it leads the batches, `false` once another replica does.
    #[must_use]
    pub fn new(
        ports: OutboxRelayPorts,
        clock: Arc<dyn Clock>,
        settings: OutboxRelaySettings,
        leading: Arc<watch::Sender<bool>>,
    ) -> Self {
        Self {
            ports,
            clock,
            settings,
            held: Mutex::new(None),
            unfinished: Mutex::new(None),
            judged: Arc::new(TopicVerdict::default()),
            sampled: Mutex::new(None),
            leading,
            hold: None,
            check_request: None,
            checks_at_leadership: Mutex::new(None),
        }
    }

    /// The same relay, which is held back by the anti-entropy task (FR-77): it publishes nothing
    /// while the state topic holds a version above PostgreSQL's, and a leader that took over
    /// publishes nothing until a check of the task has completed since. The task's verdict is read
    /// from the shared state in every leader batch, so the task and the relay need not run on the
    /// same replica; `hold` is the in-process copy of the verdict of the replica that runs the task.
    #[must_use]
    pub fn with_hold(mut self, hold: Arc<TopicAheadHold>) -> Self {
        self.hold = Some(hold);
        self
    }

    /// The same relay, which asks the anti-entropy task for a check as soon as this replica takes
    /// leadership (and after every later takeover), so that the wait for a completed check ends
    /// within the time of one check instead of the rest of `ANTI_ENTROPY_HEAD_INTERVAL`. The
    /// relay still publishes nothing until a check has completed since it took leadership.
    #[must_use]
    pub fn with_check_request(mut self, request: Arc<CheckRequest>) -> Self {
        self.check_request = Some(request);
        self
    }

    /// Whether nothing may be appended to the topic now: it is ahead of PostgreSQL, or no check of
    /// the anti-entropy task has completed since this replica took leadership.
    async fn held_back(&self, batch: &mut dyn LeaderBatch) -> Result<bool, BoxError> {
        let Some(hold) = &self.hold else {
            return Ok(false);
        };
        let state = batch
            .read_topic_ahead(AntiEntropyChecker::TASK.name())
            .await?;
        let checked = self.checked_since_leadership(state.checks);
        Ok(hold.is_set() || state.held || !checked)
    }

    /// Whether a check completed after this replica first led: the count of checks it saw then is
    /// the baseline. The first batch of a leadership sets the baseline and asks for the check that
    /// ends the wait.
    fn checked_since_leadership(&self, checks: u64) -> bool {
        let mut baseline = locked(&self.checks_at_leadership);
        let Some(at_leadership) = *baseline else {
            *baseline = Some(checks);
            drop(baseline);
            self.request_check();
            return false;
        };
        checks > at_leadership
    }

    fn request_check(&self) {
        if let Some(request) = &self.check_request {
            request.request();
        }
    }

    /// The loop that runs the task: a batch every [`POLL_INTERVAL`], or as soon as `wake` is
    /// notified.
    #[must_use]
    pub fn into_loop(
        self,
        leadership: Arc<dyn SingletonLeadership>,
        clock: Arc<dyn Clock>,
        wake: Arc<Notify>,
    ) -> SingletonLoop {
        let poll = SingletonInterval::clamped(POLL_INTERVAL);
        SingletonLoop::new(Self::TASK, poll, leadership, clock, Arc::new(self)).with_wake(wake)
    }

    /// The same relay, which shares its verdict on the topics with a [`RelayInspection`] task
    /// that renews it outside the batches.
    #[must_use]
    pub fn with_verdict(mut self, verdict: Arc<TopicVerdict>) -> Self {
        self.judged = verdict;
        self
    }

    /// Whether the configuration of the topics allows publishing now. The verdict is trusted for
    /// `verdict_ttl`; the inspection task renews it before then, and a batch asks the cluster
    /// itself only when no verdict is recent (the first batch, or an inspection that is late).
    async fn configuration_allows(&self) -> Result<bool, BoxError> {
        let now = self.clock.now();
        match self.judged.recent(now, self.settings.verdict_ttl) {
            Some(allowed) => Ok(allowed),
            None => judge(self.ports.inspector.as_ref(), &self.judged, now).await,
        }
    }

    /// The epoch this replica publishes under; a replica that is not the latest leader takes the
    /// relay over first.
    async fn epoch(&self) -> Result<RelayEpoch, BoxError> {
        let current = self.ports.store.current_relay_epoch().await?;
        if self.holds(current) {
            Ok(current)
        } else {
            self.take_over(current).await
        }
    }

    fn holds(&self, epoch: RelayEpoch) -> bool {
        *locked(&self.held) == Some(epoch)
    }

    /// Increments the relay epoch and publishes the latest state of every key under it; a
    /// takeover of this replica that is still `current` and failed before its republication was
    /// done is finished instead, without a second increment.
    async fn take_over(&self, current: RelayEpoch) -> Result<RelayEpoch, BoxError> {
        let takeover = match self.unfinished_at(current) {
            Some(takeover) => takeover,
            None => self.start_takeover().await?,
        };
        self.publish_in_chunks(&takeover.republish, takeover.epoch)
            .await?;
        *locked(&self.unfinished) = None;
        *locked(&self.held) = Some(takeover.epoch);
        log_takeover(takeover.epoch);
        Ok(takeover.epoch)
    }

    /// The unfinished takeover of this replica when its epoch is still `current`.
    fn unfinished_at(&self, current: RelayEpoch) -> Option<Takeover> {
        locked(&self.unfinished)
            .clone()
            .filter(|takeover| takeover.epoch == current)
    }

    /// Increments the epoch and remembers the takeover until its republication is done.
    async fn start_takeover(&self) -> Result<Takeover, BoxError> {
        let takeover = Takeover::from(self.ports.store.take_over_relay().await?);
        *locked(&self.unfinished) = Some(takeover.clone());
        Ok(takeover)
    }

    async fn publish_in_chunks(
        &self,
        rows: &[OutboxRow],
        epoch: RelayEpoch,
    ) -> Result<(), BoxError> {
        let size = usize::try_from(self.settings.batch_size)
            .unwrap_or(usize::MAX)
            .max(1);
        for chunk in rows.chunks(size) {
            self.publish(chunk, epoch).await?;
        }
        Ok(())
    }

    /// Appends `rows` and marks them published once the producer acknowledged every one.
    async fn publish(&self, rows: &[OutboxRow], epoch: RelayEpoch) -> Result<(), BoxError> {
        if rows.is_empty() {
            return Ok(());
        }
        let records: Vec<PolicyLogRecord> = rows
            .iter()
            .map(|row| PolicyLogRecord::of(row, epoch))
            .collect();
        let offsets = self
            .ports
            .producer
            .publish(&records)
            .await
            .inspect_err(|error| self.forget_epoch_when_fenced(error))?;
        if offsets.len() != rows.len() {
            return Err(Box::new(IncompleteAcknowledgement {
                sent: rows.len(),
                acknowledged: offsets.len(),
            }));
        }
        let published: Vec<PublishedRow> = rows
            .iter()
            .zip(offsets)
            .map(|(row, offset)| PublishedRow { id: row.id, offset })
            .collect();
        self.ports
            .store
            .mark_published(&published, epoch, self.clock.now())
            .await?;
        log_published_offset(&published);
        Ok(())
    }

    /// A fenced producer means that a newer producer session exists: the next batch takes the
    /// relay over again. An unfinished takeover is kept: it is finished under its own epoch while
    /// that is still the relay epoch, which is the case when the session that was fenced is an
    /// older one of this replica (a replica that leads again after another one led); a relay that
    /// really took over has moved the epoch before it opened its producer.
    fn forget_epoch_when_fenced(&self, error: &PolicyLogError) {
        if matches!(error, PolicyLogError::Fenced(_)) {
            *locked(&self.held) = None;
        }
    }

    /// Emits the age of the oldest unpublished row, at most once per
    /// [`BACKLOG_SAMPLE_INTERVAL`]. A row that cannot be read is logged and never stops the relay.
    async fn report_backlog(&self) {
        let now = self.clock.now();
        if sampled_recently(*locked(&self.sampled), now) {
            return;
        }
        *locked(&self.sampled) = Some(now);
        match self.ports.store.oldest_unpublished_at().await {
            Ok(oldest) => log_oldest_unpublished(waited(now, oldest)),
            Err(error) => log_backlog_unreadable(&error),
        }
    }
}

/// Whether the last sample is younger than [`BACKLOG_SAMPLE_INTERVAL`] at `now`.
fn sampled_recently(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.and_then(|last| now.duration_since(last).ok())
        .is_some_and(|age| age < BACKLOG_SAMPLE_INTERVAL)
}

/// The seconds from `oldest` to `now`; 0 when no row waits or the clock stepped back.
fn waited(now: SystemTime, oldest: Option<SystemTime>) -> f64 {
    oldest
        .and_then(|oldest| now.duration_since(oldest).ok())
        .map_or(0.0, |waited| waited.as_secs_f64())
}

#[async_trait::async_trait]
impl SingletonWork for OutboxRelay {
    async fn run(&self, batch: &mut dyn LeaderBatch) -> Result<(), BoxError> {
        self.leading.send_replace(true);
        self.report_backlog().await;
        if self.held_back(batch).await? {
            log_held_back();
            return Ok(());
        }
        if !self.configuration_allows().await? {
            return Ok(());
        }
        let epoch = self.epoch().await?;
        let rows = self
            .ports
            .store
            .claim_unpublished(self.settings.batch_size)
            .await?;
        self.publish(&rows, epoch).await
    }

    async fn on_follower(&self) {
        self.leading.send_replace(false);
        *locked(&self.checks_at_leadership) = None;
    }
}

mod upkeep;
pub use upkeep::{RelayCleanup, RelayInspection};

#[cfg(test)]
mod tests;
