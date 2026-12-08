//! What a document analysis leaves of the router's validation to the argument definitions of a
//! supergraph (QA-2 of issue #27, FR-26).
//!
//! The router validates every operation against the supergraph before it plans it. An operation
//! that bypasses the router must pass the same validation, or the bypass would answer what the
//! router refuses. The analysis checks the rules that need no argument definition and records what
//! does: the arguments each field selection gives, and the pairs of fields that one response name
//! merges, whose types must be equal. It also records the type each variable declares, which the
//! values of every request must coerce to (QA-3 of issue #27).

use std::collections::BTreeSet;

use crate::value_object::graphql_coordinate::GraphQlCoordinate;

/// The value an argument is given, as far as validation reads it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArgumentValue {
    /// A variable, with the type its definition declares as printed (`[ID!]!`).
    Variable(String),
    /// The literal `null`.
    Null,
    /// An integer literal that fits 32 bits.
    Int,
    /// A float literal.
    Float,
    /// A string literal.
    String,
    /// `true` or `false`.
    Boolean,
    /// Any other literal: an enum value, a list, an object or an integer past 32 bits.
    Other,
}

/// The arguments that one selection of a field gives, in the order written.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArgumentUse {
    /// The field selected.
    pub coordinate: GraphQlCoordinate,
    /// Each argument's name and value.
    pub arguments: Vec<(String, ArgumentValue)>,
}

/// The argument uses, the merged fields and the declared variables of a document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingValidation {
    uses: BTreeSet<ArgumentUse>,
    same_types: BTreeSet<(GraphQlCoordinate, GraphQlCoordinate)>,
    variables: BTreeSet<(String, String)>,
}

impl PendingValidation {
    /// Records the arguments of one field selection.
    pub fn add_use(&mut self, used: ArgumentUse) {
        self.uses.insert(used);
    }

    /// Records that one response name merges the fields at `first` and `other`, so their types
    /// must be equal; nothing when they are the same field.
    pub fn add_same_type(&mut self, first: &GraphQlCoordinate, other: &GraphQlCoordinate) {
        if first != other {
            self.same_types.insert((first.clone(), other.clone()));
        }
    }

    /// Records that the variable `name` is declared with the type printed as `type_text`.
    pub fn add_variable(&mut self, name: &str, type_text: &str) {
        self.variables
            .insert((name.to_owned(), type_text.to_owned()));
    }

    /// The argument uses, each once.
    pub fn uses(&self) -> impl Iterator<Item = &ArgumentUse> {
        self.uses.iter()
    }

    /// The pairs of fields whose types must be equal, each once.
    pub fn same_types(&self) -> impl Iterator<Item = &(GraphQlCoordinate, GraphQlCoordinate)> {
        self.same_types.iter()
    }

    /// Each declared variable with the type it declares as printed (`[ID!]!`), by name and type,
    /// each pair once: documents united under one name may declare it with two types.
    pub fn variables(&self) -> impl Iterator<Item = (&str, &str)> {
        self.variables
            .iter()
            .map(|(name, type_text)| (name.as_str(), type_text.as_str()))
    }

    /// The number of records it holds, which weighs it in a cache.
    #[must_use]
    pub fn len(&self) -> usize {
        self.uses
            .len()
            .saturating_add(self.same_types.len())
            .saturating_add(self.variables.len())
    }

    /// Whether it holds no record.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The records of both.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self {
            uses: self.uses.union(&other.uses).cloned().collect(),
            same_types: self.same_types.union(&other.same_types).cloned().collect(),
            variables: self.variables.union(&other.variables).cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests;
