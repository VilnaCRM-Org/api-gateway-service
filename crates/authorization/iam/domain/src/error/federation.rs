//! Domain errors of the Federation v2 subgraph schemas.

use super::spec::InvalidSpec;
use crate::federation::subgraph::SubgraphName;

/// A subgraph SDL that cannot take part in a composition.
///
/// It does not parse, it does not link the Federation v2 specification, or it uses a federation
/// directive outside the supported subset (`@key`, `@shareable`, `@external`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidSubgraph {
    /// The document is over a limit or does not parse.
    #[error(transparent)]
    Spec(#[from] InvalidSpec),
    /// No `@link` to `https://specs.apollo.dev/federation/v2.x` on the schema.
    #[error("The subgraph {subgraph} must link the Federation v2 specification with @link.")]
    NotFederationV2 {
        /// The subgraph.
        subgraph: SubgraphName,
    },
    /// A federation directive outside the supported subset is used on a type, field, argument,
    /// enum value or the schema.
    #[error(
        "The subgraph {subgraph} uses the unsupported federation directive @{directive} on {coordinate}."
    )]
    UnsupportedDirective {
        /// The subgraph.
        subgraph: SubgraphName,
        /// Where the directive is used: `Type`, `Type.field`, `Type.field(argument:)`,
        /// `Enum.VALUE` or `schema`.
        coordinate: String,
        /// The federation name of the directive, without `@`.
        directive: String,
    },
}

impl InvalidSubgraph {
    /// The composition error code of ADR 0034: `NOT_FEDERATION_V2` or `UNSUPPORTED_DIRECTIVE`;
    /// `None` for a document that does not parse, which the specification upload already refuses.
    #[must_use]
    pub const fn code(&self) -> Option<&'static str> {
        match self {
            Self::Spec(_) => None,
            Self::NotFederationV2 { .. } => Some("NOT_FEDERATION_V2"),
            Self::UnsupportedDirective { .. } => Some("UNSUPPORTED_DIRECTIVE"),
        }
    }
}

#[cfg(test)]
mod tests;
