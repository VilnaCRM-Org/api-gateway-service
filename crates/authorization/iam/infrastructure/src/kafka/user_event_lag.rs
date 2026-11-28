//! The reader of the lag of the User service consumer (FR-82).
//!
//! [`IdleUserEventLag`] serves an `iam-control` that consumes no User service events: nothing is
//! consumed, so nothing is behind. The consumer of Story 13.5 brings the reader that measures the
//! lag of its consumer group.

use std::time::Duration;

use iam_domain::{KafkaMetadataUnavailable, UserEventLagReader};

/// A consumer that is never behind, because none is configured.
#[derive(Debug, Clone, Copy, Default)]
pub struct IdleUserEventLag;

#[async_trait::async_trait]
impl UserEventLagReader for IdleUserEventLag {
    async fn lag(&self) -> Result<Duration, KafkaMetadataUnavailable> {
        Ok(Duration::ZERO)
    }
}

#[cfg(test)]
mod tests;
