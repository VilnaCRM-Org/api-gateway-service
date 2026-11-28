//! The hit ratio of the token memo, as the metric event `token_memo_hit_ratio` (Story 16.2).

use std::sync::atomic::{AtomicU64, Ordering};

/// How many credentials were resolved and how many of them the memos could not answer.
///
/// A resolution that ran the verifier is a miss; one that the positive or the negative memo
/// answered, or that waited for the verification of a concurrent caller, is a hit.
#[derive(Debug, Default)]
pub(super) struct MemoTally {
    lookups: AtomicU64,
    misses: AtomicU64,
}

impl MemoTally {
    /// Counts one resolution.
    pub(super) fn lookup(&self) {
        self.lookups.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts one resolution that ran the verifier.
    pub(super) fn miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    /// Emits the share of the resolutions so far that the memos answered.
    pub(super) fn report(&self) {
        let lookups = self.lookups.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let value = ratio(lookups.saturating_sub(misses), lookups);
        tracing::debug!(
            target: "metrics",
            metric = "token_memo_hit_ratio",
            value,
        );
    }
}

/// `hits` over `lookups`, both scaled down together until they convert to `f64` exactly; 0 when
/// there is no lookup.
fn ratio(hits: u64, lookups: u64) -> f64 {
    let (mut hits, mut lookups) = (hits, lookups);
    while lookups > u64::from(u32::MAX) {
        hits >>= 1;
        lookups >>= 1;
    }
    let hits = u32::try_from(hits).unwrap_or(u32::MAX);
    let lookups = u32::try_from(lookups).unwrap_or(u32::MAX);
    if lookups == 0 {
        0.0
    } else {
        f64::from(hits) / f64::from(lookups)
    }
}

#[cfg(test)]
mod tests;
