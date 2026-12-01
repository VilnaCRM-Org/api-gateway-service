//! The metric events of the forwarder (Story 16.2): the residence of a request in the gateway,
//! the round trip to an endpoint by its zone and the share of the attempts that cross a zone.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iam_domain::Zone;
use tokio::time::Instant;

/// The zone label of an endpoint that reports none.
const NO_ZONE: &str = "unknown";

/// The moment the gateway accepted a request, kept in the extensions of the request by the pipeline
/// and read by the forwarder to tell how long the gateway itself held the request.
#[derive(Debug, Clone, Copy)]
pub struct Accepted(Instant);

impl Accepted {
    /// The moment of now.
    #[must_use]
    pub fn now() -> Self {
        Self(Instant::now())
    }
}

/// What the gateway itself spent on a request: from its accept to the upstream write, and, once the
/// response body ends, from the first byte of the upstream to the last byte of the client. The time
/// the upstream spent in between is not the gateway's.
#[derive(Debug, Clone, Copy)]
pub(super) struct Residence {
    before_upstream: Duration,
    first_byte: Instant,
}

impl Residence {
    /// The residence of a request accepted at `accepted`, written to the upstream at `written`
    /// and answered, as of now, with the first byte. Without an accept time there is none.
    #[must_use]
    pub(super) fn answered(accepted: Option<Accepted>, written: Instant) -> Option<Self> {
        let Accepted(accepted) = accepted?;
        Some(Self {
            before_upstream: written.saturating_duration_since(accepted),
            first_byte: Instant::now(),
        })
    }

    /// Emits the metric event `gateway_residence_seconds`: the body has ended.
    pub(super) fn finish(self) {
        let relaying = Instant::now().saturating_duration_since(self.first_byte);
        let total = self.before_upstream.saturating_add(relaying);
        let seconds = total.as_secs_f64();
        tracing::debug!(
            target: "metrics",
            metric = "gateway_residence_seconds",
            seconds,
        );
    }
}

/// The attempts that were made to an endpoint whose zone and the zone of the pod are both known, and
/// how many of them went to another zone.
#[derive(Debug, Default)]
pub(super) struct ZoneTally {
    counted: AtomicU64,
    crossed: AtomicU64,
}

impl ZoneTally {
    /// Counts an attempt to an endpoint in `endpoint` from a pod in `own` and emits the metric event
    /// `upstream_cross_zone_ratio`. An attempt whose zones are not both known is not counted.
    pub(super) fn attempted(&self, own: Option<&Zone>, endpoint: Option<&Zone>) {
        let (Some(own), Some(endpoint)) = (own, endpoint) else {
            return;
        };
        let counted = self
            .counted
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let crossing = u64::from(own != endpoint);
        let crossed = self
            .crossed
            .fetch_add(crossing, Ordering::Relaxed)
            .saturating_add(crossing);
        let value = ratio(crossed, counted);
        tracing::debug!(
            target: "metrics",
            metric = "upstream_cross_zone_ratio",
            value,
        );
    }
}

/// `part` over `whole`, both scaled down together until they convert to `f64` exactly; 0 when
/// `whole` is 0.
fn ratio(part: u64, whole: u64) -> f64 {
    let (mut part, mut whole) = (part, whole);
    while whole > u64::from(u32::MAX) {
        part >>= 1;
        whole >>= 1;
    }
    let part = u32::try_from(part).unwrap_or(u32::MAX);
    let whole = u32::try_from(whole).unwrap_or(u32::MAX);
    if whole == 0 {
        0.0
    } else {
        f64::from(part) / f64::from(whole)
    }
}

/// Emits the metric event `upstream_rtt_seconds`: how long an endpoint in `zone` took to answer
/// with its headers. A dot of the zone becomes an underscore, since a label value is a word.
pub(super) fn round_trip(zone: Option<&Zone>, elapsed: Duration) {
    let zone = zone.map_or(Cow::Borrowed(NO_ZONE), |zone| label_of(zone.as_str()));
    let seconds = elapsed.as_secs_f64();
    let zone = zone.as_ref();
    tracing::debug!(
        target: "metrics",
        metric = "upstream_rtt_seconds",
        seconds,
        zone,
    );
}

/// The zone as a label value: copied only when it holds a dot to replace.
fn label_of(zone: &str) -> Cow<'_, str> {
    if zone.contains('.') {
        Cow::Owned(zone.replace('.', "_"))
    } else {
        Cow::Borrowed(zone)
    }
}

#[cfg(test)]
mod tests;
