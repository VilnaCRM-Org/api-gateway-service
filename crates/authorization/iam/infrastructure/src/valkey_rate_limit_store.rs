//! The shared rate counters in Valkey (Story 12.2, FR-65).
//!
//! One `EVALSHA` of the GCRA script per stage and request decides the request against every
//! policy of the stage (Story 2.4 of #23), each on its key `rl:<policyId>:<keyHash>`, whose theoretical arrival time lives as long as it lies in the future.
//! The script reads the time of the server, so every pod of the fleet decides on one clock. When
//! the server has lost the script (`SCRIPT FLUSH`, a restart) the first call answers `NOSCRIPT`,
//! the script is loaded again and the same request is decided normally.
//!
//! The adapter keeps one multiplexed connection and drops it after a failure, so the next call
//! connects again (to the new master after a Sentinel failover). The application bounds every call
//! with `RATE_LIMIT_STORE_TIMEOUT` and drops the future of a call that is too slow. That bound does
//! not have to cover opening a connection: one attempt at a time runs in a task of its own with an
//! overall limit, the calls that find no connection wait for it, and it caches the connection for
//! the later calls even when every waiter has been dropped. A call that is dropped, or fails, after
//! it was given a connection drops that connection, because a connection that hangs would otherwise
//! stay cached and fail every later call. The connection also carries a connect timeout and a
//! response timeout of its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use async_trait::async_trait;
use iam_domain::{
    RateCheck, RateDecision, RateDecisionRule, RateKey, RateLimitStore, RateLimitStoreError,
    RatePolicyId,
};
use redis::Script;
use redis::aio::MultiplexedConnection;
use shared_domain::BoxError;

use self::connecting::{Connecting, Opened};

mod connecting;
mod endpoint;

pub use endpoint::{InvalidValkeyCa, InvalidValkeyUrl, ValkeyCaCertificates, ValkeyEndpoint};

/// The GCRA script, loaded by its digest.
const GCRA_SCRIPT: &str = include_str!("valkey_rate_limit_store/script.lua");

/// The shared counter in Valkey.
pub struct ValkeyRateLimitStore {
    endpoint: ValkeyEndpoint,
    ca: Option<ValkeyCaCertificates>,
    script: Script,
    connection: Arc<Connecting<MultiplexedConnection>>,
}

/// One cached connection with its number.
#[derive(Debug)]
struct Cached<C> {
    generation: u64,
    connection: C,
}

/// The cached connection and the number of the one that is cached, so that a call which used an
/// older connection cannot drop a newer one that another caller cached since. A call reads it
/// without a lock (Story 2.4 of #23, FR-11).
#[derive(Debug)]
struct ConnectionSlot<C> {
    generation: AtomicU64,
    cached: ArcSwapOption<Cached<C>>,
}

impl<C: Clone> ConnectionSlot<C> {
    fn empty() -> Self {
        Self {
            generation: AtomicU64::new(0),
            cached: ArcSwapOption::empty(),
        }
    }

    /// The cached connection with its generation.
    fn cached(&self) -> Option<(u64, C)> {
        self.cached
            .load()
            .as_ref()
            .map(|cached| (cached.generation, cached.connection.clone()))
    }

    /// Caches `connection` and returns its generation.
    fn store(&self, connection: C) -> u64 {
        let generation = self
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.cached.store(Some(Arc::new(Cached {
            generation,
            connection,
        })));
        generation
    }

    /// Clears the slot only while it still holds the connection of `generation`.
    fn clear(&self, generation: u64) {
        self.cached.rcu(|current| {
            current
                .as_ref()
                .filter(|cached| cached.generation != generation)
                .map(Arc::clone)
        });
    }
}

impl ValkeyRateLimitStore {
    /// A store over `endpoint`; it connects on its first call.
    #[must_use]
    pub fn new(endpoint: ValkeyEndpoint) -> Self {
        Self {
            endpoint,
            ca: None,
            script: Script::new(GCRA_SCRIPT),
            connection: Arc::new(Connecting::empty()),
        }
    }

    /// The same store with `ca` as the trust of a `rediss://` endpoint, in place of the trust
    /// store of the host.
    #[must_use]
    pub fn with_ca(mut self, ca: ValkeyCaCertificates) -> Self {
        self.ca = Some(ca);
        self
    }

    /// The key of one counter: the policy and the hash of the key parts, nothing else.
    #[must_use]
    pub fn key_of(policy_id: &RatePolicyId, key: &RateKey) -> String {
        format!("rl:{policy_id}:{}", key.key_hash())
    }

    async fn connected(&self) -> Opened<MultiplexedConnection> {
        let open = || {
            let (endpoint, ca) = (self.endpoint.clone(), self.ca.clone());
            async move { endpoint.connect(ca.as_ref()).await }
        };
        self.connection.connected(open).await
    }

    /// Decides the request against every check in one call of the script; a stage without a
    /// check admits it without asking the server.
    async fn decide(&self, checks: &[RateCheck<'_>]) -> Result<RateDecision, RateLimitStoreError> {
        if checks.is_empty() {
            return Ok(RateDecision::Admit);
        }
        let (generation, mut connection) = self.connected().await.map_err(unavailable)?;
        let mut guard = DropConnection::armed(self, generation);
        let mut invocation = self.script.prepare_invoke();
        for check in checks {
            invocation
                .key(Self::key_of(check.policy_id, check.key))
                .arg(micros_up(check.rule.emission_interval()))
                .arg(micros_up(check.rule.tolerance()));
        }
        let reply: (i64, i64) = invocation
            .invoke_async(&mut connection)
            .await
            .map_err(unavailable)?;
        guard.disarm();
        Ok(decision_of(reply))
    }
}

/// Drops the cached connection of the store unless it is disarmed, which a call does only once
/// the server answered: a call that fails, or whose future its caller drops, leaves the guard
/// armed. It drops only the connection its call used, never a newer one.
struct DropConnection<'store> {
    store: &'store ValkeyRateLimitStore,
    generation: u64,
    armed: bool,
}

impl<'store> DropConnection<'store> {
    const fn armed(store: &'store ValkeyRateLimitStore, generation: u64) -> Self {
        Self {
            store,
            generation,
            armed: true,
        }
    }

    const fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DropConnection<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.store.connection.slot.clear(self.generation);
        }
    }
}

impl std::fmt::Debug for ValkeyRateLimitStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ValkeyRateLimitStore")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl RateLimitStore for ValkeyRateLimitStore {
    async fn check(
        &self,
        policy_id: &RatePolicyId,
        key: &RateKey,
        rule: &RateDecisionRule,
    ) -> Result<RateDecision, RateLimitStoreError> {
        let check = RateCheck {
            policy_id,
            key,
            rule,
        };
        self.decide(&[check]).await
    }

    /// Every policy of a stage in one `EVALSHA`: one round trip per stage, not per policy.
    async fn check_all(
        &self,
        checks: &[RateCheck<'_>],
    ) -> Result<RateDecision, RateLimitStoreError> {
        self.decide(checks).await
    }
}

/// The duration in whole microseconds, rounded up and at least 1, the unit of the script.
fn micros_up(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos().div_ceil(1_000))
        .unwrap_or(u64::MAX)
        .max(1)
}

/// What the script answered: `{1, 0}` admits, `{0, retry_after}` rejects.
fn decision_of((admitted, retry_after_micros): (i64, i64)) -> RateDecision {
    if admitted == 1 {
        return RateDecision::Admit;
    }
    RateDecision::Reject {
        retry_after: Duration::from_micros(u64::try_from(retry_after_micros).unwrap_or(0)),
    }
}

fn unavailable(error: impl Into<BoxError>) -> RateLimitStoreError {
    RateLimitStoreError::Unavailable(error.into())
}

#[cfg(test)]
mod tests;
