//! `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`: how many authorization plans of federated operations
//! the gateway keeps (Story 8.1 of issue #27, FR-25, NFR-18).

use super::{Parsed, bounded};
use crate::bootstrap::gateway::federated_plan_cache::DEFAULT_CAPACITY;

/// The largest accepted capacity.
const MAX_CAPACITY: u64 = 1_000_000;

/// `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`: an integer from 1 to 1000000, 10000 when unset.
pub(super) fn federated_plan_cache_capacity(raw: Option<&str>) -> Parsed<u64> {
    bounded(raw, DEFAULT_CAPACITY, 1..=MAX_CAPACITY)
}
