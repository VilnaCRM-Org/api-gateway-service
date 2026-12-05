//! Trusted document repository double and trusted document fixtures of the IAM context.

use std::time::SystemTime;

use async_trait::async_trait;
use iam_domain::{
    ActorRef, ClientName, DocumentHash, RepositoryError, SystemComponent, TrustedDocument,
    TrustedDocumentPageQuery, TrustedDocumentParts, TrustedDocumentRepository,
};

/// A stored trusted document of `client_name` whose hash repeats `fill` (a lower-case hexadecimal
/// digit) 64 times, registered by `system:startup` at the epoch.
///
/// The hash is not the sha256 of the document: the double never checks it.
///
/// # Panics
///
/// Panics when `fill` is not a lower-case hexadecimal digit or `client_name` breaks its pattern.
#[expect(
    clippy::expect_used,
    reason = "a fixture with an invalid hash or client name is a defect of the test"
)]
#[must_use]
pub fn trusted_document(fill: char, client_name: &str, document: &str) -> TrustedDocument {
    TrustedDocument::restore(TrustedDocumentParts {
        hash: DocumentHash::new(&fill.to_string().repeat(DocumentHash::LENGTH))
            .expect("a hexadecimal digit"),
        client_name: ClientName::new(client_name).expect("a valid client name"),
        document: document.to_owned(),
        created_by: ActorRef::System(SystemComponent::Startup),
        created_at: SystemTime::UNIX_EPOCH,
    })
}

/// What the double answers with.
#[derive(Debug)]
enum Answer {
    Holding(Vec<TrustedDocument>),
    Failing,
}

/// A trusted document repository that answers from memory with the rules of the port.
///
/// Pages follow the order of the hashes. The count is the number of held documents unless
/// [`FakeTrustedDocumentRepository::counting`] fixed it.
#[derive(Debug)]
pub struct FakeTrustedDocumentRepository {
    answer: Answer,
    count: Option<u64>,
}

impl FakeTrustedDocumentRepository {
    /// A repository without trusted documents.
    #[must_use]
    pub const fn new() -> Self {
        Self::holding(Vec::new())
    }

    /// A repository that holds the documents.
    #[must_use]
    pub const fn holding(documents: Vec<TrustedDocument>) -> Self {
        Self {
            answer: Answer::Holding(documents),
            count: None,
        }
    }

    /// A repository that answers `Unavailable`.
    #[must_use]
    pub const fn failing() -> Self {
        Self {
            answer: Answer::Failing,
            count: None,
        }
    }

    /// The same repository, whose count is `count` whatever it holds.
    #[must_use]
    pub const fn counting(mut self, count: u64) -> Self {
        self.count = Some(count);
        self
    }

    /// The held documents in the order of their hashes.
    fn sorted(&self) -> Result<Vec<TrustedDocument>, RepositoryError> {
        match &self.answer {
            Answer::Holding(documents) => {
                let mut sorted = documents.clone();
                sorted.sort_by(|left, right| left.parts().hash.cmp(&right.parts().hash));
                Ok(sorted)
            }
            Answer::Failing => Err(RepositoryError::Unavailable(
                "in-memory repository failure".into(),
            )),
        }
    }
}

impl Default for FakeTrustedDocumentRepository {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TrustedDocumentRepository for FakeTrustedDocumentRepository {
    async fn find(&self, hash: &DocumentHash) -> Result<Option<TrustedDocument>, RepositoryError> {
        Ok(self
            .sorted()?
            .into_iter()
            .find(|document| &document.parts().hash == hash))
    }

    async fn find_page(
        &self,
        query: &TrustedDocumentPageQuery,
    ) -> Result<Vec<TrustedDocument>, RepositoryError> {
        let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
        Ok(self
            .sorted()?
            .into_iter()
            .filter(|document| {
                query
                    .after
                    .as_ref()
                    .is_none_or(|after| &document.parts().hash > after)
            })
            .take(limit)
            .collect())
    }

    async fn count(&self) -> Result<u64, RepositoryError> {
        let held = self.sorted()?.len();
        Ok(self
            .count
            .unwrap_or_else(|| u64::try_from(held).unwrap_or(u64::MAX)))
    }
}

#[cfg(test)]
mod tests;
