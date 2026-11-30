//! Publication reader double: the newest published `__head` row and the oldest unpublished row.

use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use iam_domain::{Publication, PublicationReader, RepositoryError};

/// A publication reader that answers what the test set.
#[derive(Debug, Default)]
pub struct FakePublicationReader {
    publication: Mutex<Publication>,
    failing: bool,
}

impl FakePublicationReader {
    /// A reader of an outbox that holds nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A reader that answers `Unavailable`.
    #[must_use]
    pub fn failing() -> Self {
        Self {
            publication: Mutex::new(Publication::default()),
            failing: true,
        }
    }

    /// A reader that answers `publication`.
    #[must_use]
    pub const fn holding(publication: Publication) -> Self {
        Self {
            publication: Mutex::new(publication),
            failing: false,
        }
    }

    /// Replaces what the reader answers.
    pub fn set(&self, publication: Publication) {
        *self
            .publication
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = publication;
    }
}

#[async_trait]
impl PublicationReader for FakePublicationReader {
    async fn publication(&self) -> Result<Publication, RepositoryError> {
        if self.failing {
            return Err(RepositoryError::Unavailable(
                "in-memory reader failure".into(),
            ));
        }
        Ok(*self
            .publication
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }
}
