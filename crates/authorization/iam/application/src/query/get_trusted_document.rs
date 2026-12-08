//! Reads one trusted document by its hash (ADR 0034, Epic 7, FR-22).

use std::sync::Arc;

use iam_domain::{DocumentHash, TrustedDocumentParts, TrustedDocumentRepository};
use shared_domain::{Query, QueryHandler};

use crate::error::IamError;

/// Asks for the trusted document with the hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GetTrustedDocumentQuery {
    /// The hash of the document.
    pub hash: DocumentHash,
}

impl Query for GetTrustedDocumentQuery {
    type Output = Option<TrustedDocumentParts>;
    type Error = IamError;
    const NAME: &'static str = "GetTrustedDocumentQuery";
}

/// Handles [`GetTrustedDocumentQuery`]: the stored document, or none for an unknown hash.
#[derive(Debug)]
pub struct GetTrustedDocumentQueryHandler {
    documents: Arc<dyn TrustedDocumentRepository>,
}

impl GetTrustedDocumentQueryHandler {
    /// A handler over the trusted document repository.
    #[must_use]
    pub const fn new(documents: Arc<dyn TrustedDocumentRepository>) -> Self {
        Self { documents }
    }

    async fn get(
        &self,
        query: GetTrustedDocumentQuery,
    ) -> Result<Option<TrustedDocumentParts>, IamError> {
        let document = self.documents.find(&query.hash).await?;
        Ok(document.map(|document| document.parts().clone()))
    }
}

#[async_trait::async_trait]
impl QueryHandler<GetTrustedDocumentQuery> for GetTrustedDocumentQueryHandler {
    async fn handle(
        &self,
        query: GetTrustedDocumentQuery,
    ) -> Result<Option<TrustedDocumentParts>, IamError> {
        self.get(query).await
    }
}

#[cfg(test)]
mod tests;
