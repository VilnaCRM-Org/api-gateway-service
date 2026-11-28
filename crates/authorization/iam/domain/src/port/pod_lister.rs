//! Port that lists the gateway pods for Sync-Fence (FR-76).

use shared_domain::BoxError;

use crate::sync_fence::GatewayPod;

/// The pods cannot be listed.
#[derive(Debug, thiserror::Error)]
#[error("the gateway pods cannot be listed")]
pub struct PodListError(#[source] pub BoxError);

/// Lists the gateway pods by the fleet label as a consistent read, including Pending and
/// Terminating pods with the state of their containers.
#[async_trait::async_trait]
pub trait PodLister: std::fmt::Debug + Send + Sync {
    /// The gateway pods now.
    ///
    /// # Errors
    ///
    /// [`PodListError`] when the source of the list fails; a fence then cannot count its pods.
    async fn list(&self) -> Result<Vec<GatewayPod>, PodListError>;
}
