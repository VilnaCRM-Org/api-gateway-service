//! Doubles of the Federation v2 ports of the IAM context: the subgraph registrations and the
//! content hasher of a composed supergraph.

use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use iam_domain::{
    ContentHash, ContentHasher, RepositoryError, ServiceName, SubgraphRegistration,
    SubgraphRegistrationRepository,
};

/// A registration repository that keeps the registrations in memory, one per service.
#[derive(Debug)]
pub struct FakeSubgraphRegistrationRepository {
    stored: Option<Mutex<Vec<SubgraphRegistration>>>,
}

impl FakeSubgraphRegistrationRepository {
    /// A repository without registrations.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stored: Some(Mutex::new(Vec::new())),
        }
    }

    /// A repository that answers `Unavailable`.
    #[must_use]
    pub const fn failing() -> Self {
        Self { stored: None }
    }

    /// Stores `registration`, replacing the registration of the same service; the failing
    /// repository stores nothing.
    pub fn save(&self, registration: SubgraphRegistration) {
        if let Some(stored) = &self.stored {
            let mut stored = stored.lock().unwrap_or_else(PoisonError::into_inner);
            stored.retain(|other| other.parts().service != registration.parts().service);
            stored.push(registration);
        }
    }

    /// The registrations ordered by service, or `Unavailable` for the failing repository.
    fn sorted(&self) -> Result<Vec<SubgraphRegistration>, RepositoryError> {
        let mut registrations = self
            .stored
            .as_ref()
            .map(|stored| {
                stored
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            })
            .ok_or_else(|| RepositoryError::Unavailable("in-memory repository failure".into()))?;
        registrations.sort_by(|left, right| left.parts().service.cmp(&right.parts().service));
        Ok(registrations)
    }
}

impl Default for FakeSubgraphRegistrationRepository {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SubgraphRegistrationRepository for FakeSubgraphRegistrationRepository {
    async fn find(
        &self,
        service: &ServiceName,
    ) -> Result<Option<SubgraphRegistration>, RepositoryError> {
        Ok(self
            .sorted()?
            .into_iter()
            .find(|registration| &registration.parts().service == service))
    }

    async fn find_all(&self) -> Result<Vec<SubgraphRegistration>, RepositoryError> {
        self.sorted()
    }
}

/// A content hasher whose hash is the length of the content.
///
/// The eight big-endian bytes of the length repeat across the 32 bytes of the hash, so content of
/// equal length hashes equally.
#[derive(Debug, Default, Clone, Copy)]
pub struct LengthHasher;

impl ContentHasher for LengthHasher {
    fn hash(&self, content: &[u8]) -> ContentHash {
        let length = u64::try_from(content.len())
            .unwrap_or(u64::MAX)
            .to_be_bytes();
        let mut bytes = [0_u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = length.get(index % 8).copied().unwrap_or_default();
        }
        ContentHash::from_bytes(bytes)
    }
}
