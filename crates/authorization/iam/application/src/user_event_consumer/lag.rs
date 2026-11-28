//! The lag of the consumer of the User service events, as the status of the policy reads it
//! (FR-82).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iam_domain::{KafkaMetadataUnavailable, UserEventLagReader};

/// How far the consumer is behind: how old the oldest revocation is that it holds but has not
/// applied, zero while it is caught up. The consumer writes it; the status reads it.
#[derive(Debug, Clone, Default)]
pub struct UserEventLagGauge(Arc<AtomicU64>);

impl UserEventLagGauge {
    /// A gauge of a consumer that is caught up.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores the lag, in whole milliseconds.
    pub fn record(&self, lag: Duration) {
        let millis = u64::try_from(lag.as_millis()).unwrap_or(u64::MAX);
        self.0.store(millis, Ordering::Relaxed);
    }
}

#[async_trait::async_trait]
impl UserEventLagReader for UserEventLagGauge {
    async fn lag(&self) -> Result<Duration, KafkaMetadataUnavailable> {
        Ok(Duration::from_millis(self.0.load(Ordering::Relaxed)))
    }
}

#[cfg(test)]
mod tests;
