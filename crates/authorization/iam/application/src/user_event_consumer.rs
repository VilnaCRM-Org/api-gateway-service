//! The `UserEventConsumer` of `iam-control` (FR-18, NFR-19): a member of the consumer group of
//! `user.events.v1` that applies the revocations of the User service.
//!
//! Each polled batch is applied in order, up to `BATCH_LIMIT` events in one PostgreSQL
//! transaction with a savepoint per event (a commit of its own for every event would put a burst of
//! about 25 events per second beyond the 1 s of NFR-19), and only then is its position
//! committed on the topic, so a consumer that stops between the PostgreSQL commit and the commit of
//! the position gets the event again and finds it recorded in `iam_inbound_events`. A record that
//! fails to apply stays at the head of the batch and is tried again after a pause, so it is never
//! skipped for a transient failure. An event of an unknown type is recorded as `ignored`, and a record
//! that cannot be decoded as `dead_letter`, which is counted and alerted; both are skipped, so no
//! record blocks its partition. A revocation that the handler refuses for a reason no retry can
//! change (an invalid value, a timestamp out of range, a refusal of the domain) is recorded as
//! `dead_letter` too, logged at error and skipped; only a storage or availability failure is
//! tried again.
//!
//! The consumer never waits for Sync-Fence: the highest policy version of each batch is handed to
//! the coordinator in a task of its own, which records `revocation_propagation_seconds` when the
//! fence ends, so a gateway pod that does not answer never stalls consumption.

mod lag;
mod propagation;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    BootClock, ChangeId, InboundEvent, InboundOutcome, PolicyVersion, PropagationStore,
    RepositoryError, RevocationRepository, UserEventPosition, UserEventRecord, UserEventSource,
    UserRevocationEvent,
};
use shared_domain::{BoxError, Clock, Uuid, UuidGenerator};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::sync::watch;

use crate::command::apply_user_revocation_event::{
    ApplyUserRevocationEventCommand, EventApplied, UserRevocationApplier,
};
use crate::sync_fence_coordinator::SyncFenceCoordinator;
pub use lag::UserEventLagGauge;
use propagation::Propagation;

/// The most events that one transaction applies. The transaction holds the lock of the policy
/// epoch row, which every administrative write waits for, so a poll of any size is cut into
/// transactions of this size. Each event is a savepoint, that is a subtransaction, and a backend
/// caches at most 64 subtransaction ids (`PGPROC_MAX_CACHED_SUBXIDS`); beyond that the snapshots
/// of every session of the cluster turn to the slow `pg_subtrans` lookup. 50 stays below the
/// cache with room for the subtransactions of the statements inside a change.
const BATCH_LIMIT: usize = 50;

/// The event type that a record of a dead letter carries: it never reached a type.
const UNDECODABLE: &str = "undecodable";

/// The Sync-Fence of the consumer: the coordinator and the boot clock that its instants are read
/// on.
#[derive(Debug, Clone)]
pub struct RevocationFence {
    /// Waits for the gateway pods.
    pub coordinator: Arc<SyncFenceCoordinator>,
    /// The boot clock of `t_ack` and of the propagation time.
    pub boot_clock: Arc<dyn BootClock>,
}

/// The ports of [`UserEventConsumer`].
#[derive(Clone)]
pub struct UserEventConsumerPorts {
    /// The topic `user.events.v1`.
    pub source: Arc<dyn UserEventSource>,
    /// Applies a batch of revocation events in one transaction.
    pub applier: Arc<dyn UserRevocationApplier>,
    /// Records the events that are skipped.
    pub revocations: Arc<dyn RevocationRepository>,
    /// Reads the offset at which the relay published a policy version.
    pub propagation: Arc<dyn PropagationStore>,
    /// Waits for the gateway pods; none runs no fence.
    pub fence: Option<RevocationFence>,
    /// The current time.
    pub clock: Arc<dyn Clock>,
    /// The identifier source.
    pub uuid_generator: Arc<dyn UuidGenerator>,
    /// Receives how far behind the consumer is.
    pub lag: UserEventLagGauge,
}

impl std::fmt::Debug for UserEventConsumerPorts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UserEventConsumerPorts")
            .field("source", &self.source)
            .field("fence", &self.fence)
            .finish_non_exhaustive()
    }
}

/// The settings of [`UserEventConsumer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserEventConsumerSettings {
    /// How long the consumer waits after a failed poll or a failed apply before it tries again.
    pub retry_delay: Duration,
    /// How long a fence waits for the relay to publish a policy version (`PUBLISH_WAIT_TIMEOUT`).
    pub publish_wait: Duration,
}

/// Applies the revocations of the User service as a member of the consumer group.
#[derive(Debug)]
pub struct UserEventConsumer {
    ports: UserEventConsumerPorts,
    settings: UserEventConsumerSettings,
    propagation: Option<Propagation>,
}

impl UserEventConsumer {
    /// A consumer over `ports` with `settings`.
    #[must_use]
    pub fn new(ports: UserEventConsumerPorts, settings: UserEventConsumerSettings) -> Self {
        let propagation = ports.fence.clone().map(|fence| {
            Propagation::new(fence, Arc::clone(&ports.propagation), settings.publish_wait)
        });
        Self {
            ports,
            settings,
            propagation,
        }
    }

    /// Consumes until `stop` is set, then leaves the group.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut backlog = VecDeque::new();
        let mut applied = Vec::new();
        while !*stop.borrow() {
            let stepped = self
                .step_until_stop(&mut backlog, &mut applied, &mut stop)
                .await;
            if stepped == Some(false) {
                self.pause(&mut stop).await;
            }
            if stepped.is_none() {
                break;
            }
        }
        self.ports.source.close().await;
    }

    /// One step, unless the consumer stops first: `None` when it stopped.
    async fn step_until_stop(
        &self,
        backlog: &mut VecDeque<UserEventRecord>,
        applied: &mut Vec<PolicyVersion>,
        stop: &mut watch::Receiver<bool>,
    ) -> Option<bool> {
        tokio::select! {
            progressed = self.step(backlog, applied) => Some(progressed),
            stopping = stop.wait_for(|stopping| *stopping) => {
                drop(stopping);
                None
            }
        }
    }

    /// Waits for the retry delay, or less when the consumer stops.
    async fn pause(&self, stop: &mut watch::Receiver<bool>) {
        tokio::select! {
            () = tokio::time::sleep(self.settings.retry_delay) => {}
            stopping = stop.wait_for(|stopping| *stopping) => drop(stopping),
        }
    }

    /// One step: polls when no record waits, applies the waiting records, commits their position
    /// and hands the policy versions to the fence. `false` when the step failed and the consumer
    /// pauses.
    async fn step(
        &self,
        backlog: &mut VecDeque<UserEventRecord>,
        applied: &mut Vec<PolicyVersion>,
    ) -> bool {
        if backlog.is_empty() && !self.fill(backlog).await {
            return false;
        }
        if backlog.is_empty() {
            self.ports.lag.record(Duration::ZERO);
            tokio::task::yield_now().await;
            return true;
        }
        self.ports.lag.record(self.oldest_age(backlog));
        if let Err(error) = self.drain(backlog, applied).await {
            log_apply_failed(error.as_ref());
            return false;
        }
        self.ports.lag.record(Duration::ZERO);
        self.finish(applied).await;
        true
    }

    /// Polls the source into the empty backlog; `false` when the poll failed.
    async fn fill(&self, backlog: &mut VecDeque<UserEventRecord>) -> bool {
        match self.ports.source.poll().await {
            Ok(records) => {
                backlog.extend(records);
                true
            }
            Err(error) => {
                log_poll_failed(&error);
                false
            }
        }
    }

    /// How long ago the oldest waiting revocation happened, by the clock of the User service.
    fn oldest_age(&self, backlog: &VecDeque<UserEventRecord>) -> Duration {
        let oldest = backlog
            .iter()
            .filter_map(|record| match record {
                UserEventRecord::Revocation { event, .. } => Some(event.occurred_at),
                UserEventRecord::Unknown { .. } | UserEventRecord::Undecodable { .. } => None,
            })
            .min();
        oldest
            .and_then(|at| self.ports.clock.now().duration_since(at).ok())
            .unwrap_or(Duration::ZERO)
    }

    /// Applies the records at the head of the backlog in order; a record leaves the backlog only
    /// when it was applied or skipped. The revocations at the head go to the applier together.
    async fn drain(
        &self,
        backlog: &mut VecDeque<UserEventRecord>,
        applied: &mut Vec<PolicyVersion>,
    ) -> Result<(), BoxError> {
        while let Some(record) = backlog.front() {
            match record {
                UserEventRecord::Revocation { .. } => {
                    self.apply_revocations(backlog, applied).await?;
                }
                UserEventRecord::Unknown {
                    event_id,
                    event_type,
                    position,
                } => {
                    self.skip_unknown(*event_id, event_type, position).await?;
                    backlog.pop_front();
                }
                UserEventRecord::Undecodable { reason, position } => {
                    self.skip_undecodable(reason, position).await?;
                    backlog.pop_front();
                }
            }
        }
        Ok(())
    }

    /// Applies the run of revocations at the head of the backlog in one batch and settles the
    /// outcomes in order; the first failure that a retry may change is returned.
    async fn apply_revocations(
        &self,
        backlog: &mut VecDeque<UserEventRecord>,
        applied: &mut Vec<PolicyVersion>,
    ) -> Result<(), BoxError> {
        let commands = self.revocation_commands(backlog);
        let outcomes = self.ports.applier.apply_batch(commands.clone()).await;
        if outcomes.is_empty() {
            return Err("the applier answered no event of the batch".into());
        }
        // The versions are committed already: they are fenced even when a dead letter that comes
        // before them cannot be recorded, since the retry finds them applied and yields none.
        applied.extend(
            outcomes
                .iter()
                .filter_map(|outcome| outcome.as_ref().ok().copied().flatten()),
        );
        for (command, outcome) in commands.iter().zip(outcomes) {
            self.settle((&command.event, &command.position), outcome)
                .await?;
            backlog.pop_front();
        }
        Ok(())
    }

    /// The commands of the revocations at the head of the backlog, at most [`BATCH_LIMIT`].
    fn revocation_commands(
        &self,
        backlog: &VecDeque<UserEventRecord>,
    ) -> Vec<ApplyUserRevocationEventCommand> {
        backlog
            .iter()
            .take(BATCH_LIMIT)
            .map_while(|record| match record {
                UserEventRecord::Revocation { event, position } => {
                    Some(ApplyUserRevocationEventCommand {
                        change_id: ChangeId::from_uuid(self.ports.uuid_generator.generate()),
                        event: event.clone(),
                        position: position.clone(),
                    })
                }
                UserEventRecord::Unknown { .. } | UserEventRecord::Undecodable { .. } => None,
            })
            .collect()
    }

    /// Settles a revocation with its outcome: an applied one is logged (its version is already
    /// collected for the fence), one
    /// that was refused for good is dead-lettered, and a failure that a retry may change is
    /// returned and leaves the revocation at the head of the backlog.
    async fn settle(
        &self,
        head: (&UserRevocationEvent, &UserEventPosition),
        outcome: EventApplied,
    ) -> Result<(), BoxError> {
        match outcome {
            Ok(_) => log_lag(self.ports.clock.now(), head.0.occurred_at),
            Err(error) if error.is_refusal() => {
                self.dead_letter(head, error.to_string()).await?;
            }
            Err(error) => return Err(Box::new(error)),
        }
        Ok(())
    }

    /// Records the revocation that the handler refused for good as a dead letter and skips it, so
    /// the revocations behind it still apply. Only a failure to record it is tried again.
    async fn dead_letter(
        &self,
        (event, position): (&UserRevocationEvent, &UserEventPosition),
        reason: String,
    ) -> Result<(), BoxError> {
        let skipped = skipped(
            event.event_id,
            event.kind.event_type(),
            InboundOutcome::DeadLetter,
            Some(reason.clone()),
        );
        self.record_skipped(skipped, position).await?;
        log_refused(position, &reason);
        Ok(())
    }

    /// Commits the position after everything polled was applied, and fences the highest version
    /// that the batch produced.
    async fn finish(&self, applied: &mut Vec<PolicyVersion>) {
        if let Err(error) = self.ports.source.commit().await {
            log_commit_failed(&error);
        }
        let highest = applied.drain(..).max();
        if let (Some(version), Some(propagation)) = (highest, &self.propagation) {
            propagation.spawn(version);
        }
    }

    /// Records an event of an unknown type as ignored.
    async fn skip_unknown(
        &self,
        event_id: Uuid,
        event_type: &str,
        position: &UserEventPosition,
    ) -> Result<(), BoxError> {
        let skipped = skipped(event_id, event_type, InboundOutcome::Ignored, None);
        self.record_skipped(skipped, position).await?;
        Ok(())
    }

    /// Records a record that cannot be decoded as a dead letter.
    async fn skip_undecodable(
        &self,
        reason: &str,
        position: &UserEventPosition,
    ) -> Result<(), BoxError> {
        let skipped = skipped(
            self.ports.uuid_generator.generate(),
            UNDECODABLE,
            InboundOutcome::DeadLetter,
            Some(reason.to_owned()),
        );
        self.record_skipped(skipped, position).await?;
        log_dead_letter(position, reason);
        Ok(())
    }

    /// Records the event that is skipped, once per event id.
    async fn record_skipped(
        &self,
        skipped: Skipped,
        position: &UserEventPosition,
    ) -> Result<(), RepositoryError> {
        let event = InboundEvent {
            event_id: skipped.event_id,
            topic: position.topic.clone(),
            partition: position.partition,
            offset: position.offset,
            event_type: skipped.event_type,
            outcome: skipped.outcome,
            error: skipped.error,
            processed_at: self.ports.clock.now(),
        };
        self.ports.revocations.record_inbound_event(&event).await?;
        Ok(())
    }
}

/// What the record of a skipped event holds besides its position.
struct Skipped {
    event_id: Uuid,
    event_type: String,
    outcome: InboundOutcome,
    error: Option<String>,
}

fn skipped(
    event_id: Uuid,
    event_type: &str,
    outcome: InboundOutcome,
    error: Option<String>,
) -> Skipped {
    Skipped {
        event_id,
        event_type: event_type.to_owned(),
        outcome,
        error,
    }
}

/// Emits the metric event `user_events_consumer_lag_seconds`: how long ago the User service says
/// the event happened, when it was applied.
fn log_lag(now: SystemTime, occurred_at: SystemTime) {
    let seconds = now
        .duration_since(occurred_at)
        .unwrap_or(Duration::ZERO)
        .as_secs_f64();
    let metric = "user_events_consumer_lag_seconds";
    let message = "user event applied";
    tracing::info!(metric, seconds, "{message}");
}

/// Emits the metric event `user_events_dead_letters_total` and the alert of a record that could
/// not be decoded; the reason never holds a part of the payload.
fn log_dead_letter(position: &UserEventPosition, reason: &str) {
    let metric = "user_events_dead_letters_total";
    let message = "a user event could not be decoded and was skipped";
    let failure = DependencyFailure::of_kind(
        "user_events.decode",
        Dependency::MessageBroker,
        ErrorKind::InvalidData,
    );
    log_failure!(ERROR, failure, message; metric, topic = %position.topic, partition = position.partition, offset = position.offset, reason);
}

/// Emits the metric event `user_events_dead_letters_total` and the alert of a revocation that the
/// handler refused for good; the reason never holds a part of the payload.
fn log_refused(position: &UserEventPosition, reason: &str) {
    let metric = "user_events_dead_letters_total";
    let message = "a user event was refused and was skipped";
    let failure = DependencyFailure::of_kind(
        "user_events.apply",
        Dependency::Process,
        ErrorKind::Rejected,
    );
    log_failure!(ERROR, failure, message; metric, topic = %position.topic, partition = position.partition, offset = position.offset, reason);
}

fn log_poll_failed(error: &iam_domain::UserEventSourceError) {
    let failure =
        DependencyFailure::caused_by("user_events.poll", Dependency::MessageBroker, error);
    log_failure!(WARN, failure, "user events could not be polled");
}

fn log_apply_failed(error: &(dyn std::error::Error + 'static)) {
    let failure = DependencyFailure::caused_by("user_events.apply", Dependency::Database, error);
    log_failure!(
        WARN,
        failure,
        "a user event could not be applied; it is tried again"
    );
}

fn log_commit_failed(error: &iam_domain::UserEventSourceError) {
    let failure =
        DependencyFailure::caused_by("user_events.commit", Dependency::MessageBroker, error);
    log_failure!(
        WARN,
        failure,
        "the position of the user events was not committed"
    );
}

#[cfg(test)]
mod tests;
