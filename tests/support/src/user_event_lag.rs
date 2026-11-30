//! User event lag double: the lag the consumer reports, or a failing metadata read.

use std::time::Duration;

use async_trait::async_trait;
use iam_domain::{KafkaMetadataUnavailable, UserEventLagReader};

/// A lag reader that answers what the test set.
#[derive(Debug, Clone, Copy)]
pub struct FakeUserEventLag {
    answer: Option<Duration>,
}

impl FakeUserEventLag {
    /// A consumer that is `lag` behind.
    #[must_use]
    pub const fn of(lag: Duration) -> Self {
        Self { answer: Some(lag) }
    }

    /// A consumer that is not behind.
    #[must_use]
    pub const fn caught_up() -> Self {
        Self::of(Duration::ZERO)
    }

    /// Kafka metadata that cannot be read.
    #[must_use]
    pub const fn unavailable() -> Self {
        Self { answer: None }
    }
}

#[async_trait]
impl UserEventLagReader for FakeUserEventLag {
    async fn lag(&self) -> Result<Duration, KafkaMetadataUnavailable> {
        self.answer
            .ok_or_else(|| KafkaMetadataUnavailable("in-memory metadata failure".into()))
    }
}
