//! Lists the trusted documents with cursor pagination (ADR 0034, Epic 7, FR-22).

use std::sync::Arc;

use iam_domain::{
    DocumentHash, TrustedDocumentPageQuery, TrustedDocumentParts, TrustedDocumentRepository,
};
use shared_domain::{Query, QueryHandler};

use crate::error::IamError;

/// The largest page of trusted documents.
pub const MAX_PAGE_SIZE: u32 = 100;

/// Asks for one page of the trusted documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListTrustedDocumentsQuery {
    /// The largest number of documents of the page; a value outside 1 to [`MAX_PAGE_SIZE`] is
    /// brought into that range.
    pub limit: u32,
    /// The last hash of the previous page; none for the first page.
    pub after: Option<DocumentHash>,
}

/// One page of trusted documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDocumentPage {
    /// The documents of the page, in the order of their hashes.
    pub documents: Vec<TrustedDocumentParts>,
    /// The cursor of the next page: the last hash of this one; none when none follows.
    pub next_after: Option<DocumentHash>,
}

impl Query for ListTrustedDocumentsQuery {
    type Output = TrustedDocumentPage;
    type Error = IamError;
    const NAME: &'static str = "ListTrustedDocumentsQuery";
}

/// Handles [`ListTrustedDocumentsQuery`].
///
/// It reads one document more than the page holds, to know whether another page follows without a
/// second query.
#[derive(Debug)]
pub struct ListTrustedDocumentsQueryHandler {
    documents: Arc<dyn TrustedDocumentRepository>,
}

impl ListTrustedDocumentsQueryHandler {
    /// A handler over the trusted document repository.
    #[must_use]
    pub const fn new(documents: Arc<dyn TrustedDocumentRepository>) -> Self {
        Self { documents }
    }

    async fn list(
        &self,
        query: ListTrustedDocumentsQuery,
    ) -> Result<TrustedDocumentPage, IamError> {
        let limit = query.limit.clamp(1, MAX_PAGE_SIZE);
        let read = TrustedDocumentPageQuery {
            limit: limit.saturating_add(1),
            after: query.after,
        };
        let mut documents: Vec<TrustedDocumentParts> = self
            .documents
            .find_page(&read)
            .await?
            .iter()
            .map(|document| document.parts().clone())
            .collect();
        let size = usize::try_from(limit).unwrap_or(usize::MAX);
        let next_after = documents
            .get(size.saturating_sub(1))
            .filter(|_last| documents.len() > size)
            .map(|last| last.hash.clone());
        documents.truncate(size);
        Ok(TrustedDocumentPage {
            documents,
            next_after,
        })
    }
}

#[async_trait::async_trait]
impl QueryHandler<ListTrustedDocumentsQuery> for ListTrustedDocumentsQueryHandler {
    async fn handle(
        &self,
        query: ListTrustedDocumentsQuery,
    ) -> Result<TrustedDocumentPage, IamError> {
        self.list(query).await
    }
}

#[cfg(test)]
mod tests;
