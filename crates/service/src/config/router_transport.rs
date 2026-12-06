//! `GATEWAY_ROUTER_POOL_IDLE` and `GATEWAY_ROUTER_PROTOCOL`: how the gateway talks to its router
//! sidecar over loopback (Story 9.2 of issue #27, FR-28, NFR-17).
//!
//! The spike of Hive Router recorded no Unix-domain-socket listener, so the hop is pooled
//! loopback TCP: HTTP/1.1 with keep-alive (the default) or HTTP/2 over cleartext (`h2c`), with at
//! most `GATEWAY_ROUTER_POOL_IDLE` idle connections per host.

use iam_domain::UpstreamProtocol;

use super::{Parsed, bounded};
use crate::bootstrap::gateway::upstream::DEFAULT_ROUTER_POOL_IDLE;

/// The largest accepted number of idle connections.
const MAX_POOL_IDLE: usize = 1024;

/// The reason of a protocol other than `http1` and `h2c`.
const NOT_A_PROTOCOL: &str = "must be http1 or h2c";

/// `GATEWAY_ROUTER_POOL_IDLE`: an integer from 1 to 1024, 32 when empty or unset.
pub(super) fn router_pool_idle(raw: Option<&str>) -> Parsed<usize> {
    bounded(
        raw.map(str::trim).filter(|raw| !raw.is_empty()),
        DEFAULT_ROUTER_POOL_IDLE,
        1..=MAX_POOL_IDLE,
    )
}

/// `GATEWAY_ROUTER_PROTOCOL`: `http1` or `h2c`, `http1` when empty or unset.
pub(super) fn router_protocol(raw: Option<&str>) -> Parsed<UpstreamProtocol> {
    raw.map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map_or(Ok(UpstreamProtocol::Http1), |value| {
            UpstreamProtocol::parse(value).ok_or_else(|| NOT_A_PROTOCOL.to_owned())
        })
}
