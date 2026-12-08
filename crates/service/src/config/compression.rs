//! `GATEWAY_COMPRESSION_MIN_BYTES`: the smallest response of a federated route that the gateway
//! compresses at the edge (Story 8.8 of issue #27, FR-30, NFR-20).

use super::{Parsed, bounded};
use crate::bootstrap::gateway::compression::DEFAULT_MIN_BYTES;

/// The largest accepted threshold: 16 MiB.
const MAX_MIN_BYTES: u64 = 16_777_216;

/// `GATEWAY_COMPRESSION_MIN_BYTES`: an integer from 1 to 16777216, 1024 when unset.
pub(super) fn compression_min_bytes(raw: Option<&str>) -> Parsed<u64> {
    bounded(raw, DEFAULT_MIN_BYTES, 1..=MAX_MIN_BYTES)
}
