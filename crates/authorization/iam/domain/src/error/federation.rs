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

/// A routing URL of a subgraph registration that the federation router cannot call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidRoutingUrl {
    /// The URL is longer than 2,048 bytes.
    #[error("This value must contain at most 2048 bytes.")]
    Length,
    /// The scheme is not `http` or `https`.
    #[error("This value must be an http or https URL.")]
    Scheme,
    /// The URL carries user information before its host.
    #[error("This value must not carry user information.")]
    UserInfo,
    /// The URL carries a fragment.
    #[error("This value must not carry a fragment.")]
    Fragment,
    /// The host is missing, the port is not a number from 1 to 65,535, or the URL holds a space or
    /// a control character.
    #[error("This value must be a URL with a host, such as http://billing:4001/graphql.")]
    Format,
}

impl InvalidRoutingUrl {
    /// The property that carries the invalid value, whatever the violation.
    pub const PROPERTY_PATH: &'static str = "routingUrl";

    /// The machine-readable violation code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::Scheme | Self::UserInfo | Self::Fragment | Self::Format => "format",
        }
    }
}

/// A path of a subgraph binding at which the bound gateway upstream cannot serve the subgraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidSubgraphPath {
    /// The path is longer than 2,048 bytes.
    #[error("This value must contain at most 2048 bytes.")]
    Length,
    /// The path does not start with `/`.
    #[error("This value must be an absolute path that starts with /, such as /graphql.")]
    Relative,
    /// The path holds a query, a fragment, a space or a control character.
    #[error(
        "This value must be a path without a query, a fragment, a space or a control character."
    )]
    Format,
    /// The binding names a path but no upstream.
    #[error("This value needs an upstreamId.")]
    Unbound,
}

impl InvalidSubgraphPath {
    /// The property that carries the invalid value, whatever the violation.
    pub const PROPERTY_PATH: &'static str = "path";

    /// The machine-readable violation code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::Relative | Self::Format => "format",
            Self::Unbound => "required",
        }
    }
}

#[cfg(test)]
mod tests;
