//! Port that reads how far the consumer of the User service events is behind (FR-82).

use std::time::Duration;

use shared_domain::BoxError;

/// The Kafka metadata that the lag is computed from cannot be read.
#[derive(Debug, thiserror::Error)]
#[error("the Kafka metadata is unavailable")]
pub struct KafkaMetadataUnavailable(#[source] pub BoxError);

/// Reads the lag of the `UserEventConsumer`.
#[async_trait::async_trait]
pub trait UserEventLagReader: std::fmt::Debug + Send + Sync {
    /// How old the oldest event is that the consumer has not applied yet; zero while it is not
    /// behind or no consumer is configured.
    ///
    /// # Errors
    ///
    /// [`KafkaMetadataUnavailable`] when the metadata cannot be read.
    async fn lag(&self) -> Result<Duration, KafkaMetadataUnavailable>;
}
