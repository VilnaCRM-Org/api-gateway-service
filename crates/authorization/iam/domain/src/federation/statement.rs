//! The federation writes that a change runs inside its transaction.

use crate::federation::active_supergraph::SupergraphActivation;
use crate::federation::registration::SubgraphRegistration;

/// One write of a subgraph registration or of the active supergraph, described for the unit of
/// work to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FederationStatement {
    /// Insert a subgraph registration, or replace the routing URL and the update time of the
    /// stored registration of the same service; the time of the first registration stays.
    SaveSubgraph(SubgraphRegistration),
    /// Store the supergraph as the only active one, with the policy version of the change, and
    /// deactivate the previous active supergraph; a stored supergraph with the same hash becomes
    /// active again.
    ActivateSupergraph(SupergraphActivation),
}
