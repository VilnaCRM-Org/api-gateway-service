//! Port that reads how far the outbox got, for the policy status (FR-82).

use std::time::SystemTime;

use crate::port::RepositoryError;
use crate::value_object::policy_version::PolicyVersion;

/// The newest policy version whose `__head` row Kafka acknowledged, with the offset it was stored
/// at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishedHead {
    /// The policy version.
    pub version: PolicyVersion,
    /// The offset of the `__head` record in the state topic.
    pub offset: i64,
}

/// What the outbox says about the publication of the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Publication {
    /// The newest published version, none while the outbox holds no published `__head` row.
    pub head: Option<PublishedHead>,
    /// When the oldest row that Kafka did not acknowledge yet was written, none when every row is
    /// published.
    pub oldest_unpublished_at: Option<SystemTime>,
}

/// Reads the publication state of the outbox.
#[async_trait::async_trait]
pub trait PublicationReader: std::fmt::Debug + Send + Sync {
    /// The newest published version and the oldest unpublished row now.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn publication(&self) -> Result<Publication, RepositoryError>;
}
