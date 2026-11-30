//! The request of the relay for a check of the anti-entropy task now.
//!
//! A relay that took the lease publishes nothing until a check of the task has completed since
//! (see [`crate::OutboxRelay`]). Instead of leaving it to wait for the next period of
//! `ANTI_ENTROPY_HEAD_INTERVAL`, the relay files this request when it takes the lease, and the
//! task, which runs in the same process, wakes and checks at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// Whether a check is wanted now, and the wake-up that tells the loop of the task.
///
/// The request only brings a check forward: what the check verifies, and the hold it leaves, are
/// the task's own, so no rule about publishing changes.
#[derive(Debug, Default)]
pub struct CheckRequest {
    pending: AtomicBool,
    wake: Arc<Notify>,
}

impl CheckRequest {
    /// A request that nobody filed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks for a check now: the next poll of the task is due whatever the last check was, and a
    /// loop that waits for its period starts at once.
    pub fn request(&self) {
        self.pending.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// Whether a check was asked for and not started yet.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }

    /// Takes the request for the check that starts now; `true` when there was one.
    pub(crate) fn take(&self) -> bool {
        self.pending.swap(false, Ordering::SeqCst)
    }

    /// Puts a taken request back after the check failed, without waking the loop: the retry comes
    /// with the next poll, not in a tight loop.
    pub(super) fn restore(&self) {
        self.pending.store(true, Ordering::SeqCst);
    }

    /// The wake-up of the loop of the task.
    pub(super) fn wake(&self) -> Arc<Notify> {
        Arc::clone(&self.wake)
    }
}

#[cfg(test)]
mod tests;
