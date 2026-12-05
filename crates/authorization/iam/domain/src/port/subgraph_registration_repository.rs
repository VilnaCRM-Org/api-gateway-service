//! Subgraph registration read port.

use crate::federation::registration::SubgraphRegistration;
use crate::port::RepositoryError;
use crate::value_object::service_name::ServiceName;

/// Reads the subgraph registrations. A registration is written through the
/// [`IamUnitOfWork`](crate::IamUnitOfWork); a write for a registered service replaces its routing
/// URL.
#[async_trait::async_trait]
pub trait SubgraphRegistrationRepository: std::fmt::Debug + Send + Sync {
    /// The registration of the service.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn find(
        &self,
        service: &ServiceName,
    ) -> Result<Option<SubgraphRegistration>, RepositoryError>;

    /// Every registration, ordered by service.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn find_all(&self) -> Result<Vec<SubgraphRegistration>, RepositoryError>;
}
