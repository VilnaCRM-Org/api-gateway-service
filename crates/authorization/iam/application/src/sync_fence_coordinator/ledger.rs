//! What one gateway pod is asked and what it acknowledged.

use std::sync::{Mutex, PoisonError};

use iam_domain::{BootInstant, PolicyVersion};
use tokio::sync::watch;

/// The value of the acknowledged version before the pod acknowledged any.
const NOTHING_ACKNOWLEDGED: i64 = -1;

/// The question the poll task of a pod asks next.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ask {
    pub(super) version: PolicyVersion,
    pub(super) offset: i64,
    pub(super) until: BootInstant,
}

#[derive(Debug, Default)]
struct Pending {
    ask: Option<Ask>,
    polling: bool,
}

/// The highest pending question of a pod and the highest version it acknowledged.
#[derive(Debug)]
pub(super) struct Ledger {
    acknowledged: watch::Sender<i64>,
    pending: Mutex<Pending>,
}

impl Ledger {
    pub(super) fn new() -> Self {
        Self {
            acknowledged: watch::channel(NOTHING_ACKNOWLEDGED).0,
            pending: Mutex::new(Pending::default()),
        }
    }

    /// A receiver of the acknowledged version.
    pub(super) fn subscribe(&self) -> watch::Receiver<i64> {
        self.acknowledged.subscribe()
    }

    /// Raises the pending question to `version` and the time it stays interesting to `until`;
    /// true when no poll task runs, so that the caller starts one.
    pub(super) fn request(&self, version: PolicyVersion, offset: i64, until: BootInstant) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending.ask = Some(match pending.ask {
            Some(ask) if ask.version > version => Ask {
                until: ask.until.max(until),
                ..ask
            },
            Some(ask) => Ask {
                version,
                offset,
                until: ask.until.max(until),
            },
            None => Ask {
                version,
                offset,
                until,
            },
        });
        !std::mem::replace(&mut pending.polling, true)
    }

    /// The question to ask at `now`; none, and the poll task ends, when the pod acknowledged the
    /// pending version or no write waits for it any longer.
    pub(super) fn next(&self, now: BootInstant) -> Option<Ask> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let open = pending
            .ask
            .filter(|ask| ask.version.value() > *self.acknowledged.borrow() && now < ask.until);
        if open.is_none() {
            pending.polling = false;
        }
        open
    }

    /// Records that the pod enforces `version`.
    pub(super) fn acknowledge(&self, version: PolicyVersion) {
        self.acknowledged
            .send_modify(|acknowledged| *acknowledged = (*acknowledged).max(version.value()));
    }
}
