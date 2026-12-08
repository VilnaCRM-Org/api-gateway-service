//! Federation v2 subgraph SDL parser port.

use crate::error::InvalidSubgraph;
use crate::federation::subgraph::{SubgraphName, SubgraphSchema};

/// Turns the SDL of a Federation v2 subgraph into a [`SubgraphSchema`].
///
/// The adapter refuses a document over
/// [`GraphQlSpec::MAX_SDL_BYTES`](crate::GraphQlSpec::MAX_SDL_BYTES) before it starts parsing,
/// a schema without a Federation v2 `@link` and every federation directive outside `@key`,
/// `@shareable` and `@external` where it is used; an imported but unused directive is no fault.
/// Parsing is pure computation, so the port is synchronous.
pub trait SubgraphSchemaParser: std::fmt::Debug + Send + Sync {
    /// Parses the SDL that `subgraph` publishes.
    ///
    /// # Errors
    ///
    /// [`InvalidSubgraph::Spec`] for a document over the size or nesting limit or one that does
    /// not parse, [`InvalidSubgraph::NotFederationV2`] without the federation `@link` and
    /// [`InvalidSubgraph::UnsupportedDirective`] for a federation directive outside the subset.
    fn parse(&self, subgraph: SubgraphName, sdl: &str) -> Result<SubgraphSchema, InvalidSubgraph>;
}
