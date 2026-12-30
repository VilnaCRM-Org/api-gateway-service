//! What the forwarder remembers between requests (Story 10.5).
//!
//! It holds the requests in flight and the retry budget of each upstream, and the recent answers
//! of each endpoint.
//!
//! The rules are those of the domain (`RetryBudget`, `OutlierRule`, `EndpointHealth`); this type
//! owns the counters and the clock they are read against. The clock is the one of `tokio`, which
//! tests pause.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use iam_domain::{EndpointHealth, ForwardError, OutlierRule, RetryBudget, UpstreamTarget};
use tokio::time::Instant;

use super::failure::log_refused;
use super::shared::SharedMap;

/// The least time between two log lines about refused requests of one upstream.
const REFUSAL_INTERVAL_MS: u64 = 1_000;

/// The refused requests of one upstream that no log line has counted yet. An overloaded upstream
/// refuses thousands of requests a second, and a line for each would bury every other entry.
#[derive(Debug, Default)]
struct Refusals {
    count: u64,
    next_line_ms: u64,
}

impl Refusals {
    /// Counts one more refused request at `now_ms`. The first one is logged at once; the others are
    /// logged with the first one after the interval. Returns the number of the line that is due.
    const fn counted(&mut self, now_ms: u64) -> Option<u64> {
        self.count = self.count.saturating_add(1);
        if now_ms < self.next_line_ms {
            return None;
        }
        self.next_line_ms = now_ms.saturating_add(REFUSAL_INTERVAL_MS);
        Some(std::mem::replace(&mut self.count, 0))
    }
}

/// The counters of one upstream: a request takes the lock of its own upstream only, never one
/// that other upstreams share.
#[derive(Debug)]
struct UpstreamState {
    in_flight: AtomicU32,
    budget: Mutex<RetryBudget>,
    refusals: Mutex<Refusals>,
}

/// The upstreams and endpoints that the forwarder has served.
#[derive(Debug)]
pub(super) struct Registry {
    origin: Instant,
    upstreams: SharedMap<Box<str>, UpstreamState>,
    health: SharedMap<Box<str>, Mutex<EndpointHealth>>,
    /// Taken only to record a failure, so that two failures never eject more than the share of
    /// endpoints the rule allows; a good answer never takes it.
    ejecting: Mutex<()>,
}

/// One request that the concurrency limit of its upstream admitted, counted until the permit
/// drops.
#[derive(Debug)]
pub(super) struct Permit {
    state: Arc<UpstreamState>,
}

impl Registry {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            origin: Instant::now(),
            upstreams: SharedMap::new(),
            health: SharedMap::new(),
            ejecting: Mutex::new(()),
        })
    }

    /// The milliseconds since the registry was made.
    pub(super) fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Admits one more request to the upstream of `target`, or fails at once with
    /// [`ForwardError::Overloaded`] when its `concurrencyLimit` is reached, which is logged at most
    /// once a second.
    pub(super) fn admit(&self, target: &UpstreamTarget) -> Result<Permit, ForwardError> {
        let state = self.state(target);
        let limit = target.concurrency_limit();
        let admitted = state
            .in_flight
            .try_update(Ordering::AcqRel, Ordering::Acquire, |in_flight| {
                (in_flight < limit).then(|| in_flight.saturating_add(1))
            })
            .is_ok();
        if admitted {
            return Ok(Permit { state });
        }
        let due = lock(&state.refusals).counted(self.now_ms());
        if let Some(count) = due {
            log_refused(target, count);
        }
        Err(ForwardError::Overloaded)
    }

    /// Counts a request that is sent to the upstream of `target`, a retry included.
    pub(super) fn count_request(&self, target: &UpstreamTarget) {
        self.with_budget(target, RetryBudget::record_request);
    }

    /// Spends one retry of the budget of the upstream of `target`; `false` when it is spent.
    pub(super) fn try_retry(&self, target: &UpstreamTarget) -> bool {
        self.with_budget(target, RetryBudget::try_retry)
    }

    /// The requests in flight to the upstream named `name`.
    #[cfg(test)]
    pub(super) fn in_flight(&self, name: &str) -> u32 {
        self.upstreams
            .get(name)
            .map_or(0, |state| state.in_flight.load(Ordering::Acquire))
    }

    /// Whether the endpoint `key` is ejected at `now_ms`.
    pub(super) fn is_ejected(&self, key: &str, now_ms: u64) -> bool {
        self.health
            .get(key)
            .is_some_and(|health| lock(&health).is_ejected(now_ms))
    }

    /// Counts a good answer of the endpoint `key`: the failures of an endpoint that is not ejected
    /// are forgotten.
    pub(super) fn record_success(&self, key: &str) {
        let Some(health) = self.health.get(key) else {
            return;
        };
        let now_ms = self.now_ms();
        let mut recorded = lock(&health);
        if !recorded.is_ejected(now_ms) {
            *recorded = EndpointHealth::default();
        }
    }

    /// Counts a failure of the endpoint `key`, which is one of the `offered` endpoints of its
    /// upstream, and ejects it when `rule` says so and fewer than the allowed share is ejected.
    /// Returns whether this call ejected it.
    pub(super) fn record_error<O>(&self, key: &str, rule: &OutlierRule, offered: &[O]) -> bool
    where
        O: AsRef<str>,
    {
        let _ejecting = lock(&self.ejecting);
        let now_ms = self.now_ms();
        let ejected = offered
            .iter()
            .filter(|other| self.is_ejected(other.as_ref(), now_ms))
            .count();
        let allowed = rule.may_eject(ejected, offered.len());
        let health = self.health.get_or_insert(key, || {
            (Box::from(key), Mutex::new(EndpointHealth::default()))
        });
        let mut recorded = lock(&health);
        recorded.record_error(rule, now_ms, allowed)
    }

    /// The counters of the upstream of `target`, made on its first request. The new version has its
    /// own, so that a test that overloads it takes nothing from the visitors.
    fn state(&self, target: &UpstreamTarget) -> Arc<UpstreamState> {
        let upstream = target.upstream().as_str();
        // No upstream name has a space.
        let name = if target.is_canary() {
            Cow::Owned(format!("{upstream} canary"))
        } else {
            Cow::Borrowed(upstream)
        };
        self.upstreams.get_or_insert(name.as_ref(), || {
            let state = UpstreamState {
                in_flight: AtomicU32::new(0),
                budget: Mutex::new(RetryBudget::new(target.retry_budget_percent())),
                refusals: Mutex::new(Refusals::default()),
            };
            (Box::from(name.as_ref()), state)
        })
    }

    /// Runs `change` on the retry budget of the upstream of `target`, at the percentage the
    /// upstream has now.
    fn with_budget<R>(
        &self,
        target: &UpstreamTarget,
        change: impl FnOnce(&mut RetryBudget) -> R,
    ) -> R {
        let state = self.state(target);
        let mut budget = lock(&state.budget);
        *budget = budget.with_percent(target.retry_budget_percent());
        let outcome = change(&mut budget);
        drop(budget);
        outcome
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.state
            .in_flight
            .update(Ordering::AcqRel, Ordering::Acquire, |in_flight| {
                in_flight.saturating_sub(1)
            });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
