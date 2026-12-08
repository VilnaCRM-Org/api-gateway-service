//! The supergraph SDL that the federation router executes (ADR 0034): the standard `link` v1.0
//! and `join` v0.3 form, printed deterministically from a [`ComposedSupergraph`].
//!
//! The printed text depends only on the composed subgraphs and their routing URLs, never on the
//! order the subgraphs were given in: types, fields, arguments, enum values, union members and
//! graphs are sorted, so the sha256 of the text identifies the supergraph. A text above
//! [`MAX_SUPERGRAPH_BYTES`] is refused with `SUPERGRAPH_TOO_LARGE`.

mod definitions;
mod fields;
mod printer;

use std::collections::{BTreeMap, BTreeSet};

use crate::federation::composition::{
    ComposedSupergraph, CompositionCode, CompositionError, CompositionErrors,
};
use crate::federation::subgraph::SubgraphName;

/// The largest supergraph SDL, in bytes, that is printed: 8 MiB.
pub const MAX_SUPERGRAPH_BYTES: usize = 8 * 1024 * 1024;

/// Why a composed supergraph could not be printed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SupergraphPrintError {
    /// The printed SDL exceeds [`MAX_SUPERGRAPH_BYTES`]: the composition error
    /// `SUPERGRAPH_TOO_LARGE`.
    #[error(transparent)]
    TooLarge(CompositionErrors),
    /// A composed subgraph has no routing URL, so its `join__Graph` value cannot be printed.
    #[error("The subgraph {0} has no routing URL.")]
    MissingRoutingUrl(SubgraphName),
}

/// A printed supergraph: the SDL text and the owners of every field coordinate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supergraph {
    sdl: String,
    owners: BTreeMap<String, BTreeSet<SubgraphName>>,
}

impl Supergraph {
    /// Prints `composed`, with the routing URL of each subgraph from `routing_urls`, as the
    /// standard supergraph SDL.
    ///
    /// # Errors
    ///
    /// [`SupergraphPrintError::MissingRoutingUrl`] for the first subgraph, by name, without a
    /// routing URL, and [`SupergraphPrintError::TooLarge`] when the text exceeds
    /// [`MAX_SUPERGRAPH_BYTES`].
    pub fn print(
        composed: &ComposedSupergraph,
        routing_urls: &BTreeMap<SubgraphName, String>,
    ) -> Result<Self, SupergraphPrintError> {
        let sdl = printer::print(composed, routing_urls)?;
        Ok(Self {
            sdl: bounded(composed, sdl)?,
            owners: composed.owners_by_coordinate().clone(),
        })
    }

    /// The SDL text.
    #[must_use]
    pub fn sdl(&self) -> &str {
        &self.sdl
    }

    /// The subgraphs that resolve the field `coordinate`, such as `Role.id`; `None` for a
    /// coordinate that no subgraph resolves.
    #[must_use]
    pub fn owners(&self, coordinate: &str) -> Option<&BTreeSet<SubgraphName>> {
        self.owners.get(coordinate)
    }

    /// The owner set of every field coordinate, sorted by coordinate.
    #[must_use]
    pub const fn owners_by_coordinate(&self) -> &BTreeMap<String, BTreeSet<SubgraphName>> {
        &self.owners
    }
}

/// The SDL when it is at most [`MAX_SUPERGRAPH_BYTES`] long, else `SUPERGRAPH_TOO_LARGE` naming
/// every subgraph.
fn bounded(composed: &ComposedSupergraph, sdl: String) -> Result<String, SupergraphPrintError> {
    if sdl.len() > MAX_SUPERGRAPH_BYTES {
        return Err(SupergraphPrintError::TooLarge(CompositionErrors::new(
            vec![CompositionError::new(
                CompositionCode::SupergraphTooLarge,
                "supergraph".to_owned(),
                composed
                    .subgraphs()
                    .iter()
                    .map(|schema| schema.name.clone())
                    .collect(),
            )],
        )));
    }
    Ok(sdl)
}

#[cfg(test)]
mod tests;
