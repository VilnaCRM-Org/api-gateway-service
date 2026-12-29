//! The per-replica background tasks of the service and the supervisor that stops them (FR-45).
//!
//! Every replica runs its own copy of each per-replica task. A singleton task is a
//! [`SingletonLoop`]: every replica runs the loop, and the advisory lock of its leadership lets
//! exactly one of them run each batch. [`start_tasks`] builds the supervisor, starts the rejected-attempt
//! writer and, under `service serve`, starts the singleton set ([`singleton_set`]); the stories that add a task
//! register it there. A task takes the stop
//! flag of the service and ends when it is set; [`TaskSupervisor::stop`] waits for every task for
//! the grace period and aborts what is left.

use std::sync::Arc;
use std::time::Duration;

use iam_application::{
    AntiEntropyChecker, BulkChunkRouter, BulkOperationRunner, BulkRunnerPorts,
    EmitRevocationTombstonesCommandHandler, InvalidSingletonInterval, OutboxRelay,
    PolicyMaintenance, RejectedAttemptWriter, RelayCleanup, RelayInspection, ResyncChunkCommitter,
    ResyncPorts, RevocationTombstoneEmitter, RoleDeletionChunkCommitter, RoleDeletionPorts,
    RunMaintenanceCommandHandler, SingletonLoop,
};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing::Instrument as _;

use super::{
    Adapters, AntiEntropyAdapters, OutboxRelayAdapters, forward_notifications, user_events,
};

/// Where the supervisor runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMode {
    /// Under `service serve`, until SIGTERM or SIGINT.
    Serve,
    /// Inside a test process that builds the application from the adapters.
    Test,
}

impl TaskMode {
    /// The word of the mode in the log.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Serve => "serve",
            Self::Test => "test",
        }
    }
}

/// How the tasks ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStop {
    /// Every task ended within the grace period.
    Drained,
    /// The grace period ended with tasks running; they were aborted.
    Aborted {
        /// The number of tasks that were aborted.
        remaining: usize,
    },
}

/// Runs the per-replica tasks and stops them.
#[derive(Debug)]
pub struct TaskSupervisor {
    mode: TaskMode,
    shutdown: watch::Receiver<bool>,
    tasks: JoinSet<()>,
}

impl TaskSupervisor {
    /// A supervisor without tasks; `shutdown` is the stop flag that its tasks watch.
    #[must_use]
    pub fn new(mode: TaskMode, shutdown: watch::Receiver<bool>) -> Self {
        Self {
            mode,
            shutdown,
            tasks: JoinSet::new(),
        }
    }

    /// Starts `task`, which receives the stop flag and must end when it is set.
    pub fn spawn<F, Fut>(&mut self, name: &'static str, task: F)
    where
        F: FnOnce(watch::Receiver<bool>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mode = self.mode.as_str();
        tracing::debug!(task = name, mode, "task started");
        self.tasks.spawn(task(self.shutdown.clone()));
    }

    /// Starts a singleton task: its loop runs on this replica, and its leadership decides which
    /// replica runs each batch.
    pub fn spawn_singleton(&mut self, singleton: SingletonLoop) {
        self.spawn(singleton.name(), |shutdown| singleton.run(shutdown));
    }

    /// Starts every task of `singletons`.
    pub fn spawn_singletons(&mut self, singletons: Vec<SingletonLoop>) {
        for singleton in singletons {
            self.spawn_singleton(singleton);
        }
    }

    /// The number of tasks that run.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether no task runs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Waits until every task ended or `grace` elapsed, then aborts the tasks that are left.
    ///
    /// The caller sets the stop flag first.
    pub async fn stop(mut self, grace: Duration) -> TaskStop {
        let ended = tokio::time::timeout(grace, Self::join_all(&mut self.tasks)).await;
        if ended.is_ok() {
            return TaskStop::Drained;
        }
        let remaining = self.tasks.len();
        self.tasks.abort_all();
        Self::join_all(&mut self.tasks).await;
        TaskStop::Aborted { remaining }
    }

    async fn join_all(tasks: &mut JoinSet<()>) {
        while let Some(joined) = tasks.join_next().await {
            Self::report(joined);
        }
    }

    /// Logs a task that panicked; a task that was aborted is no failure.
    fn report(joined: Result<(), tokio::task::JoinError>) {
        if let Err(error) = joined
            && !error.is_cancelled()
        {
            log_failed(&error);
        }
    }
}

fn log_failed(error: &tokio::task::JoinError) {
    let failure = DependencyFailure::caused_by("task.run", Dependency::Process, error)
        .or_kind(ErrorKind::Panic);
    log_failure!(ERROR, failure, "task failed");
}

/// The singleton tasks that `service serve` runs: maintenance, the revocation tombstone emitter, the outbox relay, anti-entropy and
/// the bulk operation runner.
///
/// There is no `service worker` mode, so the set runs inside `serve`; the stories that add a task
/// extend it here.
#[must_use]
pub fn singleton_set(adapters: &Adapters) -> Vec<SingletonLoop> {
    let mut set = Vec::new();
    set.extend(maintenance_loop(adapters));
    set.extend(tombstone_loop(adapters));
    set.extend(
        adapters
            .outbox_relay
            .as_ref()
            .map(|relay| relay_loop(adapters, relay)),
    );
    set.extend(
        adapters
            .outbox_relay
            .as_ref()
            .and_then(|relay| relay.anti_entropy.as_ref())
            .map(|anti_entropy| anti_entropy_loop(adapters, anti_entropy)),
    );
    set.push(bulk_loop(adapters));
    set
}

/// The loop of the bulk operation runner: it commits the oldest unfinished bulk operation chunk by
/// chunk, at most `BULK_MAX_RECORDS_PER_SECOND` records per second (Story 7.9).
fn bulk_loop(adapters: &Adapters) -> SingletonLoop {
    let committer = RoleDeletionChunkCommitter::new(
        RoleDeletionPorts {
            roles: Arc::clone(&adapters.roles),
            user_roles: Arc::clone(&adapters.user_roles),
            targets: Arc::clone(&adapters.bulk_targets),
            policy_epochs: Arc::clone(&adapters.policy_epochs),
            // The chunks of a role deletion are revoke-type: the unit of work that fences them
            // waits for the gateway pods before the runner commits the next chunk (Story 13.8).
            unit_of_work: Arc::clone(&adapters.write_unit_of_work),
            ids: Arc::clone(&adapters.uuid_generator),
        },
        adapters.bulk.chunker,
    );
    let resync = ResyncChunkCommitter::new(
        ResyncPorts {
            policy_epochs: Arc::clone(&adapters.policy_epochs),
            inventory: Arc::clone(&adapters.policy_inventory),
            unit_of_work: Arc::clone(&adapters.unit_of_work),
            ids: Arc::clone(&adapters.uuid_generator),
        },
        adapters.bulk.chunker,
    );
    BulkOperationRunner::new(
        BulkRunnerPorts {
            operations: Arc::clone(&adapters.bulk_operations),
            committer: Arc::new(BulkChunkRouter::new(Arc::new(committer), Arc::new(resync))),
            clock: Arc::clone(&adapters.clock),
            ids: Arc::clone(&adapters.uuid_generator),
        },
        adapters.bulk.pacing,
    )
    .into_loop(
        Arc::clone(&adapters.singleton_leadership),
        Arc::clone(&adapters.clock),
    )
}

/// The loop of the anti-entropy task: a head check every `ANTI_ENTROPY_HEAD_INTERVAL` (polled at
/// most every 10 seconds) and a shadow bootstrap every `ANTI_ENTROPY_FULL_INTERVAL`.
fn anti_entropy_loop(adapters: &Adapters, anti_entropy: &AntiEntropyAdapters) -> SingletonLoop {
    AntiEntropyChecker::new(
        anti_entropy.ports.clone(),
        Arc::clone(&adapters.clock),
        anti_entropy.settings,
        Arc::clone(&anti_entropy.counters),
        Arc::clone(&anti_entropy.hold),
    )
    .with_request(Arc::clone(&anti_entropy.request))
    .into_loop(
        Arc::clone(&adapters.singleton_leadership),
        Arc::clone(&adapters.clock),
    )
}

/// The loop of the outbox relay: a fenced batch every 100 ms, or as soon as the listener of
/// `iam_outbox` reports a committed change, led by the replica that holds the relay lease.
fn relay_loop(adapters: &Adapters, relay: &OutboxRelayAdapters) -> SingletonLoop {
    let task = OutboxRelay::new(
        relay.ports.clone(),
        Arc::clone(&adapters.clock),
        relay.settings,
        Arc::clone(&relay.leading),
    )
    .with_verdict(Arc::clone(&relay.verdict));
    let task = match &relay.anti_entropy {
        Some(anti_entropy) => task
            .with_hold(Arc::clone(&anti_entropy.hold))
            .with_check_request(Arc::clone(&anti_entropy.request)),
        None => task,
    };
    task.into_loop(
        Arc::clone(&relay.leadership),
        Arc::clone(&adapters.clock),
        Arc::clone(&relay.wake),
    )
}

/// The loop of the maintenance task over the adapters of the application; none when the interval
/// of the task is zero, which the configuration refuses.
fn maintenance_loop(adapters: &Adapters) -> Option<SingletonLoop> {
    let handler = RunMaintenanceCommandHandler::new(
        Arc::clone(&adapters.maintenance_store),
        Arc::clone(&adapters.roles),
        Arc::clone(&adapters.unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let task = PolicyMaintenance::new(
        handler,
        Arc::clone(&adapters.task_states),
        adapters.maintenance,
    );
    match task.into_loop(
        Arc::clone(&adapters.singleton_leadership),
        Arc::clone(&adapters.clock),
    ) {
        Ok(singleton) => Some(singleton),
        Err(error) => {
            log_not_started(&error);
            None
        }
    }
}

/// The loop of the revocation tombstone emitter: every `MAINTENANCE_INTERVAL` it tombstones the
/// revocation records past their prune-after instant (Story 13.6); none when the interval is zero,
/// which the configuration refuses.
fn tombstone_loop(adapters: &Adapters) -> Option<SingletonLoop> {
    let handler = EmitRevocationTombstonesCommandHandler::new(
        Arc::clone(&adapters.expired_revocations),
        Arc::clone(&adapters.unit_of_work),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    );
    let task = RevocationTombstoneEmitter::new(
        handler,
        Arc::clone(&adapters.task_states),
        adapters.maintenance.interval,
    );
    match task.into_loop(
        Arc::clone(&adapters.singleton_leadership),
        Arc::clone(&adapters.clock),
    ) {
        Ok(singleton) => Some(singleton),
        Err(error) => {
            log_tombstones_not_started(&error);
            None
        }
    }
}

fn log_tombstones_not_started(error: &InvalidSingletonInterval) {
    let failure = DependencyFailure::caused_by("task.start", Dependency::Process, error)
        .or_kind(ErrorKind::Configuration);
    log_failure!(
        ERROR,
        failure,
        "the revocation tombstone task is not started"
    );
}

fn log_not_started(error: &InvalidSingletonInterval) {
    let failure = DependencyFailure::caused_by("task.start", Dependency::Process, error)
        .or_kind(ErrorKind::Configuration);
    log_failure!(ERROR, failure, "the maintenance task is not started");
}

/// The writer that appends the buffered refusals of IAM's operations to the audit chain: it runs on
/// every replica, in every mode, because the append itself takes the chain-head lock.
fn rejected_attempt_writer(adapters: &Adapters) -> RejectedAttemptWriter {
    RejectedAttemptWriter::new(
        Arc::clone(&adapters.rejected_attempts),
        Arc::clone(&adapters.security_audit_log),
        Arc::clone(&adapters.clock),
        Arc::clone(&adapters.uuid_generator),
    )
}

/// Starts the tasks of the service: the rejected-attempt writer in every mode, and under
/// `service serve` the singleton set and the listener of the outbox wake-up.
///
/// `shutdown` is the stop flag of the service: tasks end when it is set.
#[must_use]
pub fn start_tasks(
    adapters: &Adapters,
    mode: TaskMode,
    shutdown: watch::Receiver<bool>,
) -> TaskSupervisor {
    let mut supervisor = TaskSupervisor::new(mode, shutdown);
    let writer = rejected_attempt_writer(adapters);
    supervisor.spawn("rejected-attempt-writer", |stop| writer.run(stop));
    if mode == TaskMode::Serve {
        supervisor.spawn_singletons(singleton_set(adapters));
        if let Some(consumer) = user_events::consumer(adapters) {
            supervisor.spawn("user-event-consumer", |stop| consumer.run(stop));
        }
        if let Some(relay) = adapters.outbox_relay.as_ref() {
            spawn_relay_upkeep(&mut supervisor, adapters, relay);
        }
        if let Some(relay) = adapters.outbox_relay.clone() {
            // The listener writes inside an `outbox.listener` span, so its entries are told apart
            // from those of a request.
            supervisor.spawn("outbox-listener", |shutdown| {
                forward_notifications(relay, shutdown)
                    .instrument(tracing::info_span!("outbox.listener"))
            });
        }
    }
    log_started(mode, supervisor.len());
    supervisor
}

/// Starts the inspection of the topics and the cleanup of the outbox beside the relay batches;
/// both work only while this replica leads the relay (story 1.3 of #23).
fn spawn_relay_upkeep(
    supervisor: &mut TaskSupervisor,
    adapters: &Adapters,
    relay: &OutboxRelayAdapters,
) {
    let inspection = RelayInspection::new(
        Arc::clone(&relay.ports.inspector),
        Arc::clone(&adapters.clock),
        Arc::clone(&relay.verdict),
        &relay.settings,
        relay.leading.subscribe(),
    );
    // Each task writes inside a span that names it, so its entries are told apart from those of a
    // request.
    supervisor.spawn("outbox-relay-inspection", |stop| {
        inspection.run(stop).instrument(tracing::info_span!(
            "outbox.inspection",
            task = "outbox-relay-inspection"
        ))
    });
    let cleanup = RelayCleanup::new(
        Arc::clone(&relay.ports.store),
        Arc::clone(&adapters.clock),
        relay.settings,
        relay.leading.subscribe(),
    );
    supervisor.spawn("outbox-relay-cleanup", |stop| {
        cleanup.run(stop).instrument(tracing::info_span!(
            "outbox.cleanup",
            task = "outbox-relay-cleanup"
        ))
    });
}

fn log_started(mode: TaskMode, count: usize) {
    let mode = mode.as_str();
    tracing::debug!(mode, count, "tasks started");
}

#[cfg(test)]
mod tests;
