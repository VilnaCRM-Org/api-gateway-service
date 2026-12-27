//! Port that lists every entity of the policy, so that a resync can publish them all (FR-78).

use crate::port::RepositoryError;
use crate::resync::InventoryEntry;

/// Lists the entities of the policy that the system of record holds.
///
/// The order is stable: the global token cut-off, the roles, the subjects, the upstreams, the routes, the rate policies, the
/// catalogues of the services, the trusted documents, the active supergraph and the revocations
/// of sessions and users that have no tombstone yet, each kind in the order of its key. Without the revocations a topic
/// that was lost would never match the digest of its head again.
#[async_trait::async_trait]
pub trait PolicyStateInventory: std::fmt::Debug + Send + Sync {
    /// The number of entries: one per entity that has a state record.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn count(&self) -> Result<u64, RepositoryError>;

    /// Up to `limit` entries that follow the first `offset` entries of the stable order.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn page(&self, offset: u64, limit: u64) -> Result<Vec<InventoryEntry>, RepositoryError>;
}
