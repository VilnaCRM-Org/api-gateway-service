//! Trusted document read port.

use crate::port::RepositoryError;
use crate::trusted_document::{DocumentHash, TrustedDocument};

/// What one page of trusted documents asks for: at most `limit` documents in the order of their
/// hashes, after the hash `after`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDocumentPageQuery {
    /// The largest number of documents of the page.
    pub limit: u32,
    /// The last hash of the previous page; none for the first page.
    pub after: Option<DocumentHash>,
}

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

    /// One page of trusted documents in the order of their hashes.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails or holds unusable data.
    async fn find_page(
        &self,
        query: &TrustedDocumentPageQuery,
    ) -> Result<Vec<TrustedDocument>, RepositoryError>;

    /// The number of stored trusted documents.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Unavailable`] when the storage fails.
    async fn count(&self) -> Result<u64, RepositoryError>;
}
