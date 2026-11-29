//! The last stable offset `HW0` that the bootstrap of the pod captured (FR-76, Story 13.3).
//!
//! A bootstrap reads the state topic from offset 0 up to `HW0`, so every record below it is in the
//! state the pod publishes. A write whose offset lies below `HW0` is therefore covered by the
//! bootstrap, and a pod that is still bootstrapping can tell the Sync-Fence coordinator so at once.
//! [`RecordingBootstrapLog`] watches the capture without changing what the bootstrap reads.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use iam_domain::{FramedRecord, PolicyBootstrapLog, PolicyLogTailError};
use tokio::sync::watch;

/// The record before any capture.
const NOTHING_CAPTURED: i64 = -1;

/// The highest offset the bootstraps of the pod captured as the end of the topic.
#[derive(Debug)]
pub struct BootstrapHighWater {
    captured: watch::Sender<i64>,
    staged: AtomicI64,
}

impl Default for BootstrapHighWater {
    fn default() -> Self {
        Self::new()
    }
}

impl BootstrapHighWater {
    /// A record in which nothing was captured.
    #[must_use]
    pub fn new() -> Self {
        Self {
            captured: watch::Sender::new(NOTHING_CAPTURED),
            staged: AtomicI64::new(NOTHING_CAPTURED),
        }
    }

    /// Notes the end of the topic that a running bootstrap captured. It covers nothing until
    /// [`Self::publish`] runs, because the pod does not enforce that state before its snapshot is
    /// installed.
    pub fn stage(&self, end: i64) {
        self.staged.store(end, Ordering::Release);
    }

    /// Commits the staged end once the snapshot is installed, bounded by `read_to`, the offset the
    /// installed snapshot really read up to. Nothing staged commits `read_to` alone. The committed
    /// end is replaced, not raised: a bootstrap rebuilds the state from offset 0, so when the topic
    /// was recreated or truncated and its end is lower than before, an old higher end must not
    /// claim to cover the head offsets of the new topic.
    pub fn publish(&self, read_to: i64) {
        let staged = self.staged.swap(NOTHING_CAPTURED, Ordering::AcqRel);
        let end = if staged >= 0 {
            staged.min(read_to)
        } else {
            read_to
        };
        self.captured.send_if_modified(|held| {
            let moves = end != *held;
            *held = end;
            moves
        });
    }

    /// Drops the staged end of a bootstrap that did not install a snapshot.
    pub fn discard(&self) {
        self.staged.store(NOTHING_CAPTURED, Ordering::Release);
    }

    /// Records the end of the topic that an installed snapshot read up to. The record never goes
    /// down.
    pub fn capture(&self, end: i64) {
        self.captured.send_if_modified(|held| {
            let moves = end > *held;
            if moves {
                *held = end;
            }
            moves
        });
    }

    /// Whether a captured end lies beyond `offset`, so that the record at `offset` is read by the
    /// bootstrap.
    #[must_use]
    pub fn covers(&self, offset: i64) -> bool {
        *self.captured.borrow() > offset
    }

    /// Completes once a captured end lies beyond `offset`.
    pub async fn covered(&self, offset: i64) {
        let mut record = self.captured.subscribe();
        drop(record.wait_for(|held| *held > offset).await);
    }
}

/// A bootstrap log that stages the end of the topic every capture returns, and otherwise leaves
/// every call to the log it wraps. The staged end counts only after [`BootstrapHighWater::publish`].
#[derive(Debug)]
pub struct RecordingBootstrapLog {
    inner: Arc<dyn PolicyBootstrapLog>,
    high_water: Arc<BootstrapHighWater>,
}

impl RecordingBootstrapLog {
    /// `inner`, with each captured end noted in `high_water`.
    #[must_use]
    pub fn new(inner: Arc<dyn PolicyBootstrapLog>, high_water: Arc<BootstrapHighWater>) -> Self {
        Self { inner, high_water }
    }

    async fn capture(&self) -> Result<i64, PolicyLogTailError> {
        let end = self.inner.stable_end().await?;
        self.high_water.stage(end);
        Ok(end)
    }

    async fn read(&self, from: i64, up_to: i64) -> Result<Vec<FramedRecord>, PolicyLogTailError> {
        self.inner.read_framed(from, up_to).await
    }

    async fn release(&self) {
        self.inner.close().await;
    }
}

#[async_trait::async_trait]
impl PolicyBootstrapLog for RecordingBootstrapLog {
    async fn stable_end(&self) -> Result<i64, PolicyLogTailError> {
        self.capture().await
    }

    async fn read_framed(
        &self,
        from: i64,
        up_to: i64,
    ) -> Result<Vec<FramedRecord>, PolicyLogTailError> {
        self.read(from, up_to).await
    }

    async fn close(&self) {
        self.release().await;
    }
}

#[cfg(test)]
mod tests;
