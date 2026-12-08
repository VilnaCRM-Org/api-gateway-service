//! The federation writes that a change runs inside its transaction: subgraph registrations, the
//! active supergraph and the trusted documents of the fast path (ADR 0034).

use crate::federation::active_supergraph::SupergraphActivation;
use crate::federation::registration::SubgraphRegistration;
use crate::state::key::StateKey;
use crate::trusted_document::{DocumentHash, TrustedDocument};
use crate::value_object::service_name::ServiceName;

/// One write of a subgraph registration, of the active supergraph or of a trusted document,
/// described for the unit of work to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FederationStatement {
    /// Insert a subgraph registration, or replace the routing URL, the binding and the update time
    /// of the stored registration of the same service; the time of the first registration stays.
    SaveSubgraph(SubgraphRegistration),
    /// Delete the registration of the service; a service without a registration is
    /// [`RepositoryError::NotFound`](crate::RepositoryError::NotFound), so the change writes
    /// nothing.
    RemoveSubgraph(ServiceName),
    /// Store the supergraph as the only active one, with the policy version of the change, and
    /// deactivate the previous active supergraph; a stored supergraph with the same hash becomes
    /// active again.
    ActivateSupergraph(SupergraphActivation),
    /// Insert a trusted document; a stored document with the same hash, which is the sha256 of the
    /// same document, stays as it is.
    SaveTrustedDocument(TrustedDocument),
    /// Delete the trusted document with the hash; a hash that no stored document has is
    /// [`RepositoryError::NotFound`](crate::RepositoryError::NotFound), so the change writes
    /// nothing.
    RemoveTrustedDocument(DocumentHash),
}

impl FederationStatement {
    /// The key of the policy state record the statement changes: the trusted document it saves or
    /// removes (Story 7.3), or the manifest of the supergraph it activates, which names its chunks
    /// (Story 3.8). A subgraph registration and its removal change the manifest too, which carries
    /// the binding of every bound graph of the active supergraph (Story 8.4); without an active
    /// supergraph there is no manifest, so they change nothing.
    #[must_use]
    pub fn state_key(&self) -> StateKey {
        match self {
            Self::SaveTrustedDocument(document) => {
                StateKey::TrustedDocument(document.parts().hash.clone())
            }
            Self::RemoveTrustedDocument(hash) => StateKey::TrustedDocument(hash.clone()),
            Self::ActivateSupergraph(_) | Self::SaveSubgraph(_) | Self::RemoveSubgraph(_) => {
                StateKey::SupergraphManifest
            }
        }
    }
}

#[cfg(test)]
mod tests;
