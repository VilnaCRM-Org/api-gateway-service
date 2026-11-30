//! Port of the source of User service events (FR-18).

use shared_domain::BoxError;

use crate::user_event::UserEventRecord;

/// The source could not be read or its position could not be committed.
#[derive(Debug, thiserror::Error)]
#[error("the User service event source failed: {0}")]
pub struct UserEventSourceError(#[source] pub BoxError);

/// Reads `user.events.v1` as a member of a consumer group, at least once.
///
/// A record that is polled is delivered again after a restart until its position is committed, so
/// the consumer commits only after it applied everything that the poll returned.
#[async_trait::async_trait]
pub trait UserEventSource: std::fmt::Debug + Send + Sync {
    /// The records that arrived since the last poll, in the order of their partitions; empty when
    /// none arrived within the wait of the source. A record that cannot be decoded is a
    /// [`UserEventRecord::Undecodable`], never an error, so it cannot block its partition.
    ///
    /// # Errors
    ///
    /// [`UserEventSourceError`] when the topic cannot be read; the consumer polls again.
    async fn poll(&self) -> Result<Vec<UserEventRecord>, UserEventSourceError>;

    /// Commits the positions that the last poll returned.
    ///
    /// # Errors
    ///
    /// [`UserEventSourceError`] when the commit failed; the records come again, and the idempotency
    /// of the consumer absorbs them.
    async fn commit(&self) -> Result<(), UserEventSourceError>;

    /// Leaves the group without committing, so that another member takes the partitions over at
    /// once instead of after the session timeout; the consumer calls it when it stops.
    async fn close(&self);
}
