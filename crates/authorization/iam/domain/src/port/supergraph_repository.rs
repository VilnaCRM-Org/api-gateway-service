//! Supergraph read port.

use crate::federation::active_supergraph::ActiveSupergraph;
use crate::port::RepositoryError;

/// Reads the active supergraph. A new active supergraph is written through the
/// [`IamUnitOfWork`](crate::IamUnitOfWork).
#[async_trait::async_trait]
pub trait SupergraphRepository: std::fmt::Debug + Send + Sync {
    /// The active supergraph; `None` before the first composition.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn find_active(&self) -> Result<Option<ActiveSupergraph>, RepositoryError>;
}
