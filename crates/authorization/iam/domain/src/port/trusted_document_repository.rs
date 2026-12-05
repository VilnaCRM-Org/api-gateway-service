//! Trusted document read port.

use crate::port::RepositoryError;
use crate::trusted_document::{DocumentHash, TrustedDocument};

/// Reads the trusted documents. A document is written through the
/// [`IamUnitOfWork`](crate::IamUnitOfWork); a second save of the same hash changes nothing.
#[async_trait::async_trait]
pub trait TrustedDocumentRepository: std::fmt::Debug + Send + Sync {
    /// The trusted document with the hash.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn find(&self, hash: &DocumentHash) -> Result<Option<TrustedDocument>, RepositoryError>;
}
