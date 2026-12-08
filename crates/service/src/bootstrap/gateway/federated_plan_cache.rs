//! The bounded cache of the authorization plans of federated operations (Story 8.1 of issue #27,
//! FR-25, NFR-18).
//!
//! A plan is stored under the operation hash, the sha256 of the documents of a request and their
//! selected operation names, and the hash of the supergraph it was computed against, so a new
//! supergraph never reads the plan of the old one; the entries of an old supergraph are no longer
//! asked for and leave as the least recently used.
//!
//! The cache holds at most `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` plans and at most
//! [`DEFAULT_BUDGET_BYTES`] of them by their approximate size
//! ([`FederatedAuthorizationPlan::weight`]), whichever bound is reached first: plans are inserted
//! before the grants of the subject are checked, so any authenticated subject can fill the cache
//! within its parse budget, and a plan of a field selected through a wide interface is large. Each
//! plan weighs its size but at least one share of the budget per entry (the budget divided by the
//! capacity), so light plans fill exactly the capacity and heavy ones fill the budget first; a
//! plan heavier than the whole budget is never kept. Every lookup counts in [`LOOKUPS_METRIC`] by
//! its `outcome` (`hit` or `miss`), and every plan dropped at either bound counts in
//! [`EVICTIONS_METRIC`].
//!
//! A plan carries no decision, no grant and no catalogue mark that the key does not cover: the
//! marks are resolved against the snapshot of each request (see
//! [`FederatedAuthorizationPlan`]), so a change of policy or of a catalogue needs no invalidation.
//!
//! After a snapshot that changes the supergraph or the set of trusted documents, the task of
//! [`precompute`] fills the cache with the plans of the trusted documents (Story 8.2), so that the
//! first request of a registered hash finds its plan.

use std::sync::Arc;

use iam_application::{FederatedAuthorizationPlan, FederatedPlanCache, GraphQlOperation};
use iam_domain::ChunkId;
use moka::notification::RemovalCause;
use moka::policy::EvictionPolicy;
use sha2::{Digest as _, Sha256};

/// The plans the cache holds when `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` is not set.
pub const DEFAULT_CAPACITY: u64 = 10_000;

/// The approximate bytes the plans may weigh together: 64 MiB, as the cache of analysed documents.
pub const DEFAULT_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

/// The lookups of the cache, by `outcome`: `hit` or `miss`.
pub const LOOKUPS_METRIC: &str = "iam_gateway_federated_plan_cache_lookups_total";

/// The plans dropped because the cache was at its capacity or its byte budget.
pub const EVICTIONS_METRIC: &str = "iam_gateway_federated_plan_cache_evictions_total";

/// The key of a plan: the operation hash and the supergraph hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PlanKey {
    operation: [u8; 32],
    supergraph: ChunkId,
}

impl PlanKey {
    fn of(operations: &[GraphQlOperation], supergraph: &ChunkId) -> Self {
        Self {
            operation: operation_hash(operations),
            supergraph: supergraph.clone(),
        }
    }
}

/// The plans of the federated operations in a bounded `moka` cache that drops the least recently
/// used plan at its capacity or its byte budget.
#[derive(Debug)]
pub struct MokaFederatedPlanCache {
    plans: moka::sync::Cache<PlanKey, Arc<FederatedAuthorizationPlan>>,
}

impl MokaFederatedPlanCache {
    /// An empty cache of at most `capacity` plans weighing at most [`DEFAULT_BUDGET_BYTES`].
    #[must_use]
    pub fn new(capacity: u64) -> Self {
        Self::with_budget(capacity, DEFAULT_BUDGET_BYTES)
    }

    /// An empty cache of at most `capacity` plans weighing at most `budget` bytes. Each plan
    /// weighs at least `budget / capacity` (one byte at least), so no more than `capacity` plans
    /// fit.
    #[must_use]
    pub fn with_budget(capacity: u64, budget: u64) -> Self {
        let share = budget.checked_div(capacity).unwrap_or(budget).max(1);
        let plans = moka::sync::Cache::builder()
            .max_capacity(share.saturating_mul(capacity))
            .weigher(move |_key, plan: &Arc<FederatedAuthorizationPlan>| weight(plan, share))
            .eviction_policy(EvictionPolicy::lru())
            .eviction_listener(evicted)
            .build();
        Self { plans }
    }

    /// The weight of the plans, after the pending maintenance has run.
    #[must_use]
    pub fn weighted_size(&self) -> u64 {
        self.plans.run_pending_tasks();
        self.plans.weighted_size()
    }

    /// The number of plans, after the pending maintenance has run.
    #[must_use]
    pub fn entry_count(&self) -> u64 {
        self.plans.run_pending_tasks();
        self.plans.entry_count()
    }
}

impl FederatedPlanCache for MokaFederatedPlanCache {
    fn get(
        &self,
        operations: &[GraphQlOperation],
        supergraph: &ChunkId,
    ) -> Option<Arc<FederatedAuthorizationPlan>> {
        let found = self.plans.get(&PlanKey::of(operations, supergraph));
        looked_up(if found.is_some() { "hit" } else { "miss" });
        found
    }

    fn contains(&self, operations: &[GraphQlOperation], supergraph: &ChunkId) -> bool {
        self.plans
            .contains_key(&PlanKey::of(operations, supergraph))
    }

    fn insert(
        &self,
        operations: &[GraphQlOperation],
        supergraph: &ChunkId,
        plan: Arc<FederatedAuthorizationPlan>,
    ) {
        self.plans.insert(PlanKey::of(operations, supergraph), plan);
    }
}

/// The weight of `plan`: its approximate bytes, and at least `share`.
fn weight(plan: &FederatedAuthorizationPlan, share: u64) -> u32 {
    let bytes = u64::try_from(plan.weight()).unwrap_or(u64::MAX).max(share);
    u32::try_from(bytes).unwrap_or(u32::MAX)
}

/// Counts a plan that left the cache because it was at its capacity or its budget; a replaced or an explicitly
/// removed plan is no eviction.
fn evicted(_key: Arc<PlanKey>, _plan: Arc<FederatedAuthorizationPlan>, cause: RemovalCause) {
    if cause == RemovalCause::Size {
        emit_eviction();
    }
}

/// The metric event of one lookup with its `outcome`.
fn looked_up(outcome: &'static str) {
    tracing::info!(target: "metrics", metric = LOOKUPS_METRIC, outcome);
}

/// The metric event of one eviction.
fn emit_eviction() {
    tracing::info!(target: "metrics", metric = EVICTIONS_METRIC);
}

/// The sha256 of the documents of a request and their selected operation names, each part
/// prefixed by its length so that no two different requests share the text that is hashed.
fn operation_hash(operations: &[GraphQlOperation]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(length(operations.len()));
    for operation in operations {
        hasher.update(length(operation.document.len()));
        hasher.update(operation.document.as_bytes());
        match &operation.operation_name {
            Some(name) => {
                hasher.update([1]);
                hasher.update(length(name.len()));
                hasher.update(name.as_bytes());
            }
            None => hasher.update([0]),
        }
    }
    hasher.finalize().into()
}

/// `count` as eight big-endian bytes.
fn length(count: usize) -> [u8; 8] {
    u64::try_from(count).unwrap_or(u64::MAX).to_be_bytes()
}

pub mod precompute;

#[cfg(test)]
mod tests;
