//! The `UserEventConsumer` of `iam-control` (FR-18, NFR-19): a member of the consumer group of
//! `user.events.v1` that applies the revocations of the User service.
//!
//! Each polled batch is applied in order, one change per event, and only then is its position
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
    BootClock, ChangeId, ChangeReceiptRepository, InboundEvent, InboundOutcome, PolicyVersion,
    PropagationStore, RepositoryError, RevocationRepository, UserEventPosition, UserEventRecord,
    UserEventSource, UserRevocationEvent,
};
use shared_domain::{BoxError, Clock, CommandHandler, Uuid, UuidGenerator};
use tokio::sync::watch;

use crate::command::apply_user_revocation_event::ApplyUserRevocationEventCommand;
use crate::error::IamError;
use crate::sync_fence_coordinator::SyncFenceCoordinator;
pub use lag::UserEventLagGauge;
use propagation::Propagation;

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
    /// Applies one revocation event.
    pub handler: Arc<dyn CommandHandler<ApplyUserRevocationEventCommand>>,
    /// Records the events that are skipped.
    pub revocations: Arc<dyn RevocationRepository>,
    /// Reads the receipt of an applied event, which names its policy version.
    pub receipts: Arc<dyn ChangeReceiptRepository>,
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
    /// when it was applied.
    async fn drain(
        &self,
        backlog: &mut VecDeque<UserEventRecord>,
        applied: &mut Vec<PolicyVersion>,
    ) -> Result<(), BoxError> {
        while let Some(record) = backlog.front() {
            applied.extend(self.apply(record).await?);
            backlog.pop_front();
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

    /// Applies one record; the policy version it produced, none for a skipped record or a
    /// redelivered event.
    async fn apply(&self, record: &UserEventRecord) -> Result<Option<PolicyVersion>, BoxError> {
        match record {
            UserEventRecord::Revocation { event, position } => {
                match self.revoke(event, position).await {
                    Err(error) if is_deterministic(error.as_ref()) => {
                        self.dead_letter((event, position), error.to_string())
                            .await?;
                        Ok(None)
                    }
                    applied => applied,
                }
            }
            UserEventRecord::Unknown {
                event_id,
                event_type,
                position,
            } => {
                let skipped = skipped(*event_id, event_type, InboundOutcome::Ignored, None);
                self.record_skipped(skipped, position).await?;
                Ok(None)
            }
            UserEventRecord::Undecodable { reason, position } => {
                let skipped = skipped(
                    self.ports.uuid_generator.generate(),
                    UNDECODABLE,
                    InboundOutcome::DeadLetter,
                    Some(reason.clone()),
                );
                self.record_skipped(skipped, position).await?;
                log_dead_letter(position, reason);
                Ok(None)
            }
        }
    }

    /// Applies one revocation and reads the policy version of its receipt.
    async fn revoke(
        &self,
        event: &UserRevocationEvent,
        position: &UserEventPosition,
    ) -> Result<Option<PolicyVersion>, BoxError> {
        let change_id = ChangeId::from_uuid(self.ports.uuid_generator.generate());
        self.ports
            .handler
            .handle(ApplyUserRevocationEventCommand {
                change_id,
                event: event.clone(),
                position: position.clone(),
            })
            .await?;
        log_lag(self.ports.clock.now(), event.occurred_at);
        Ok(self.version_of(change_id).await)
    }

    /// The policy version of the change; none for an event that was applied before, which left no
    /// receipt, and for a receipt that cannot be read, which only costs the fence.
    async fn version_of(&self, change_id: ChangeId) -> Option<PolicyVersion> {
        match self.ports.receipts.find(change_id).await {
            Ok(receipt) => receipt.policy_version(),
            Err(RepositoryError::NotFound) => None,
            Err(error) => {
                log_receipt_unreadable(&error);
                None
            }
        }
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
    tracing::info!(
        metric = "user_events_consumer_lag_seconds",
        seconds,
        "user event applied"
    );
}

/// Emits the metric event `user_events_dead_letters_total` and the alert of a record that could
/// not be decoded; the reason never holds a part of the payload.
fn log_dead_letter(position: &UserEventPosition, reason: &str) {
    tracing::error!(
        metric = "user_events_dead_letters_total",
        topic = %position.topic,
        partition = position.partition,
        offset = position.offset,
        reason,
        "a user event could not be decoded and was skipped"
    );
}

/// Whether no retry can change the failure of the handler: only the errors of the IAM use case
/// that name a refusal are deterministic; storage and availability failures, a concurrent change
/// and every error of another kind are tried again.
fn is_deterministic(error: &(dyn std::error::Error + 'static)) -> bool {
    error.downcast_ref::<IamError>().is_some_and(|error| {
        !matches!(
            error,
            IamError::Storage(_)
                | IamError::Conflict
                | IamError::PropagationUnavailable
                | IamError::AccessLogUnavailable
                | IamError::AccessLogTimeout
        )
    })
}

/// Emits the metric event `user_events_dead_letters_total` and the alert of a revocation that the
/// handler refused for good; the reason never holds a part of the payload.
fn log_refused(position: &UserEventPosition, reason: &str) {
    tracing::error!(
        metric = "user_events_dead_letters_total",
        topic = %position.topic,
        partition = position.partition,
        offset = position.offset,
        reason,
        "a user event was refused and was skipped"
    );
}

fn log_poll_failed(error: &iam_domain::UserEventSourceError) {
    tracing::warn!(error = %error, "user events could not be polled");
}

fn log_apply_failed(error: &(dyn std::error::Error + 'static)) {
    tracing::warn!(error = %error, "a user event could not be applied; it is tried again");
}

fn log_commit_failed(error: &iam_domain::UserEventSourceError) {
    tracing::warn!(error = %error, "the position of the user events was not committed");
}

fn log_receipt_unreadable(error: &RepositoryError) {
    tracing::warn!(error = %error, "the receipt of an applied user event could not be read");
}

#[cfg(test)]
mod tests;
