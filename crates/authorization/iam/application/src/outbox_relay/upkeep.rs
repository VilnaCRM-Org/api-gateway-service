//! The work of the relay that runs beside its batches (story 1.3 of #23): the check of the topic
//! configuration and the cleanup of old published rows. Both run only while this replica leads
//! the relay, each in a task of its own, so neither a slow inspection on a new Kafka connection
//! nor a long cleanup holds back the batch that publishes a newly committed row.

use std::sync::Arc;
use std::time::Duration;

use iam_domain::{KafkaTopicInspector, OutboxStore, RepositoryError};
use shared_domain::{BoxError, Clock};
use shared_logging::{Dependency, DependencyFailure, log_failure};
use tokio::sync::watch;

use super::{OutboxRelaySettings, TopicVerdict, judge};

/// Renews the verdict on the topics every half of `verdict_ttl`, so the batches of the relay find
/// a recent verdict and never ask the cluster themselves.
#[derive(Debug)]
pub struct RelayInspection {
    inspector: Arc<dyn KafkaTopicInspector>,
    clock: Arc<dyn Clock>,
    verdict: Arc<TopicVerdict>,
    every: Duration,
    leading: watch::Receiver<bool>,
}

impl RelayInspection {
    /// The inspection that renews `verdict` through `inspector` while `leading` is `true`.
    #[must_use]
    pub fn new(
        inspector: Arc<dyn KafkaTopicInspector>,
        clock: Arc<dyn Clock>,
        verdict: Arc<TopicVerdict>,
        settings: &OutboxRelaySettings,
        leading: watch::Receiver<bool>,
    ) -> Self {
        Self {
            inspector,
            clock,
            verdict,
            every: settings
                .verdict_ttl
                .checked_div(2)
                .unwrap_or_default()
                .max(Duration::from_millis(1)),
            leading,
        }
    }

    /// Inspects while this replica leads, until the stop flag is set or its sender is gone. A
    /// failed inspection is logged; the relay then asks the cluster itself once the verdict
    /// expired.
    pub async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        while leads_unless_stopped(&mut self.leading, &mut shutdown).await {
            let inspected = judge(self.inspector.as_ref(), &self.verdict, self.clock.now()).await;
            if let Err(error) = inspected {
                log_inspection_failed(&error);
            }
            if !pause(self.every, &mut shutdown).await {
                return;
            }
        }
    }
}

/// Deletes the rows published before the retention every `cleanup_every`, `cleanup_chunk` rows per
/// statement, so no statement holds its locks for long.
#[derive(Debug)]
pub struct RelayCleanup {
    store: Arc<dyn OutboxStore>,
    clock: Arc<dyn Clock>,
    settings: OutboxRelaySettings,
    leading: watch::Receiver<bool>,
}

impl RelayCleanup {
    /// The cleanup of `store` while `leading` is `true`.
    #[must_use]
    pub const fn new(
        store: Arc<dyn OutboxStore>,
        clock: Arc<dyn Clock>,
        settings: OutboxRelaySettings,
        leading: watch::Receiver<bool>,
    ) -> Self {
        Self {
            store,
            clock,
            settings,
            leading,
        }
    }

    /// Cleans while this replica leads, until the stop flag is set or its sender is gone.
    pub async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        while leads_unless_stopped(&mut self.leading, &mut shutdown).await {
            self.clean().await;
            if !pause(self.settings.cleanup_every, &mut shutdown).await {
                return;
            }
        }
    }

    /// One cleanup: chunks until a chunk is not full; a failed chunk ends it until the next one.
    pub async fn clean(&self) {
        let Some(before) = self.clock.now().checked_sub(self.settings.retention) else {
            return;
        };
        let chunk = self.settings.cleanup_chunk.max(1);
        let mut deleted: u64 = 0;
        loop {
            match self.store.delete_published_before(before, chunk).await {
                Ok(count) => {
                    deleted = deleted.saturating_add(count);
                    if count < u64::from(chunk) {
                        break;
                    }
                }
                Err(error) => {
                    log_cleanup_failed(&error);
                    break;
                }
            }
        }
        log_deleted(deleted);
    }
}

/// Waits until this replica leads; `false` when the service stops first or a sender is gone.
async fn leads_unless_stopped(
    leading: &mut watch::Receiver<bool>,
    shutdown: &mut watch::Receiver<bool>,
) -> bool {
    if *shutdown.borrow() {
        return false;
    }
    tokio::select! {
        led = leading.wait_for(|leads| *leads) => led.is_ok(),
        stopping = shutdown.wait_for(|stopping| *stopping) => {
            drop(stopping);
            false
        }
    }
}

/// Waits for `period`; `false` when the service stops first.
async fn pause(period: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        () = tokio::time::sleep(period) => true,
        stopping = shutdown.wait_for(|stopping| *stopping) => {
            drop(stopping);
            false
        }
    }
}

fn log_inspection_failed(error: &BoxError) {
    let failure = DependencyFailure::caused_by(
        "kafka.inspect_topics",
        Dependency::MessageBroker,
        error.as_ref(),
    );
    log_failure!(WARN, failure, "the Kafka topics could not be inspected");
}

fn log_cleanup_failed(error: &RepositoryError) {
    let failure =
        DependencyFailure::caused_by("outbox.delete_published", Dependency::Database, error);
    log_failure!(WARN, failure, "published outbox rows could not be deleted");
}

fn log_deleted(deleted: u64) {
    tracing::debug!(count = deleted, "published outbox rows deleted");
}

#[cfg(test)]
mod tests;
