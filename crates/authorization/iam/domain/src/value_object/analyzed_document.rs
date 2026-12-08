//! The coordinates a GraphQL document touches.

use crate::value_object::coordinate_set::CoordinateSet;
use crate::value_object::pending_validation::PendingValidation;

/// The result of analysing a document: the `{Type}.{field}` coordinates it selects and whether it
/// reads the schema through `__schema` or `__type`.
///
/// When the analysis vouches for the rest of the router's validation, it also holds what that
/// validation still needs from the argument definitions of a supergraph (QA-2 of issue #27).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzedDocument {
    coordinates: CoordinateSet,
    introspection: bool,
    pending: Option<PendingValidation>,
}

impl AnalyzedDocument {
    /// A result of `coordinates` and the introspection flag, for which the analysis vouches for
    /// no validation.
    #[must_use]
    pub const fn new(coordinates: CoordinateSet, introspection: bool) -> Self {
        Self {
            coordinates,
            introspection,
            pending: None,
        }
    }

    /// The same result, for which the analysis vouches for every rule of the router's validation
    /// but those of `pending`.
    #[must_use]
    pub fn with_pending_validation(mut self, pending: PendingValidation) -> Self {
        self.pending = Some(pending);
        self
    }

    /// The selected coordinates, `__typename` excluded.
    #[must_use]
    pub const fn coordinates(&self) -> &CoordinateSet {
        &self.coordinates
    }

    /// Whether the document selects `__schema` or `__type`, which the key
    /// `gql:{service}:__introspection` guards.
    #[must_use]
    pub const fn introspection(&self) -> bool {
        self.introspection
    }

    /// What the router's validation still needs from the argument definitions; `None` when the
    /// analysis does not vouch for the rest of it, so the router must validate the document.
    #[must_use]
    pub const fn pending_validation(&self) -> Option<&PendingValidation> {
        self.pending.as_ref()
    }

    /// The analysis of both documents: every coordinate of either, introspection when either
    /// reads the schema, and the pending checks of both when the analysis vouches for both.
    #[must_use]
    pub fn merged(&self, other: &Self) -> Self {
        Self {
            coordinates: self.coordinates.union(&other.coordinates),
            introspection: self.introspection || other.introspection,
            pending: self
                .pending
                .as_ref()
                .zip(other.pending.as_ref())
                .map(|(left, right)| left.union(right)),
        }
    }
}

impl Default for AnalyzedDocument {
    /// The analysis of nothing: no coordinate, no introspection and nothing left to validate,
    /// so merging it into another analysis changes nothing.
    fn default() -> Self {
        Self::new(CoordinateSet::default(), false)
            .with_pending_validation(PendingValidation::default())
    }
}

#[cfg(test)]
mod tests;
