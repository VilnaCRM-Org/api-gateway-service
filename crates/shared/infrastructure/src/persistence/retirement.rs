//! The retirement of pool connections that reached their lifetime, one at a time (FR-9 of #23).
//!
//! sqlx closes every connection that reached its lifetime when it goes back to the pool and opens
//! the replacement afterwards, so connections opened together expire together and a quiet pool
//! lost several of them at once: the first event after the quiet period then found fewer idle
//! connections than it holds at once and opened the others itself. Here a connection that reached
//! its lifetime is closed when it goes back to the pool only while no other retirement is still
//! being replaced; the others stay in use and retire at a later return. The pool keeps every other
//! connection idle meanwhile, so the cost of the replacement is paid in the background.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use shared_domain::Clock;

/// Which connections of a pool retire, shared by the hooks of the pool.
#[derive(Debug)]
pub(super) struct Retirement<C> {
    clock: C,
    lifetime: Duration,
    pause: Duration,
    replacing_since: Mutex<Option<SystemTime>>,
}

impl<C: Clock> Retirement<C> {
    /// Retires the connections older than `lifetime`, one at a time: the next one retires once the
    /// pool opened a connection after the last retirement, or `pause` after it on `clock` when the
    /// pool opened none (a pool above its warm floor does not replace a retired connection).
    pub(super) const fn new(clock: C, lifetime: Duration, pause: Duration) -> Self {
        Self {
            clock,
            lifetime,
            pause,
            replacing_since: Mutex::new(None),
        }
    }

    /// Whether the connection of `age` that goes back to the pool is closed now.
    pub(super) fn retires(&self, age: Duration) -> bool {
        if age < self.lifetime {
            return false;
        }
        let now = self.clock.now();
        let mut replacing_since = locked(&self.replacing_since);
        if replacing_since.is_some_and(|since| self.within_pause(since, now)) {
            return false;
        }
        *replacing_since = Some(now);
        true
    }

    /// Whether `now` is less than the pause after `since`; a clock that stepped back ends the pause,
    /// so a retirement is never held back for longer than the step.
    fn within_pause(&self, since: SystemTime, now: SystemTime) -> bool {
        now.duration_since(since)
            .is_ok_and(|elapsed| elapsed < self.pause)
    }

    /// Whether a connection retired and the pool has opened no connection since: the next
    /// connection that the pool opens is its replacement.
    pub(super) fn awaits_replacement(&self) -> bool {
        locked(&self.replacing_since).is_some()
    }

    /// The pool opened a connection: the replacement of the last retirement, so the next
    /// connection that reached its lifetime may retire.
    pub(super) fn connected(&self) {
        *locked(&self.replacing_since) = None;
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
