//! The composition of Federation v2 subgraphs into one supergraph (ADR 0034): the rules that
//! refuse subgraphs which do not compose, and the errors that name each rule, subgraph and
//! coordinate.
//!
//! The rules are stricter than the reference composition, so that every composed supergraph is
//! satisfiable without a satisfiability checker. This module holds the definition and type rules:
//! one kind per type name, identical shared enums, inputs, scalars, unions and interfaces,
//! identical types and arguments of a field that several subgraphs define, and one graph name per
//! subgraph. The sharing, entity and key rules and the printed supergraph build on it.

mod graph_names;
mod type_rules;

use crate::federation::subgraph::{SubgraphName, SubgraphSchema};

/// The rule a composition error breaks, with the code of ADR 0034.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompositionCode {
    /// One type name is defined with different kinds, such as an enum and an object.
    TypeKindMismatch,
    /// A shared enum, input, scalar, union or interface is not defined identically.
    DefinitionMismatch,
    /// A field defined by several subgraphs has different types.
    FieldTypeMismatch,
    /// A field defined by several subgraphs has different arguments.
    ArgumentMismatch,
    /// Several subgraphs have the same `join__Graph` value.
    GraphNameConflict,
}

impl CompositionCode {
    /// The code of ADR 0034, such as `TYPE_KIND_MISMATCH`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TypeKindMismatch => "TYPE_KIND_MISMATCH",
            Self::DefinitionMismatch => "DEFINITION_MISMATCH",
            Self::FieldTypeMismatch => "FIELD_TYPE_MISMATCH",
            Self::ArgumentMismatch => "ARGUMENT_MISMATCH",
            Self::GraphNameConflict => "GRAPH_NAME_CONFLICT",
        }
    }
}

/// One broken composition rule: the rule, the coordinate it is broken at and the subgraphs that
/// break it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, thiserror::Error)]
#[error("{}", self.message())]
pub struct CompositionError {
    coordinate: String,
    code: CompositionCode,
    subgraphs: Vec<SubgraphName>,
}

impl CompositionError {
    /// The error of `code` at `coordinate`, with `subgraphs` sorted by name.
    #[must_use]
    pub fn new(
        code: CompositionCode,
        coordinate: String,
        mut subgraphs: Vec<SubgraphName>,
    ) -> Self {
        subgraphs.sort();
        Self {
            coordinate,
            code,
            subgraphs,
        }
    }

    /// The rule.
    #[must_use]
    pub const fn code(&self) -> CompositionCode {
        self.code
    }

    /// Where the rule is broken: a graph name such as `STUB`, a type such as `Status`, a field
    /// such as `Project.name` or an argument such as `Project.tasks(first:)`.
    #[must_use]
    pub fn coordinate(&self) -> &str {
        &self.coordinate
    }

    /// The subgraphs that break the rule, sorted by name.
    #[must_use]
    pub fn subgraphs(&self) -> &[SubgraphName] {
        &self.subgraphs
    }

    /// The message that names the rule, the coordinate and the subgraphs.
    #[must_use]
    pub fn message(&self) -> String {
        let coordinate = &self.coordinate;
        let subgraphs = self
            .subgraphs
            .iter()
            .map(SubgraphName::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        match self.code {
            CompositionCode::TypeKindMismatch => {
                format!("The type {coordinate} has a different kind in the subgraphs {subgraphs}.")
            }
            CompositionCode::DefinitionMismatch => format!(
                "The type {coordinate} has different definitions in the subgraphs {subgraphs}."
            ),
            CompositionCode::FieldTypeMismatch => {
                format!("The field {coordinate} has different types in the subgraphs {subgraphs}.")
            }
            CompositionCode::ArgumentMismatch => {
                format!("The argument {coordinate} differs between the subgraphs {subgraphs}.")
            }
            CompositionCode::GraphNameConflict => {
                format!("The subgraphs {subgraphs} have the same graph name {coordinate}.")
            }
        }
    }
}

/// Every error of one composition, sorted by coordinate, then code, then subgraphs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("The subgraphs do not compose. {}", self.messages())]
pub struct CompositionErrors(Vec<CompositionError>);

impl CompositionErrors {
    /// The errors in their deterministic order.
    #[must_use]
    pub fn new(mut errors: Vec<CompositionError>) -> Self {
        errors.sort();
        Self(errors)
    }

    /// The errors, sorted by coordinate, then code, then subgraphs.
    #[must_use]
    pub fn errors(&self) -> &[CompositionError] {
        &self.0
    }

    fn messages(&self) -> String {
        self.0
            .iter()
            .map(CompositionError::message)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Composes Federation v2 subgraphs and refuses those that do not compose.
#[derive(Debug, Default, Clone, Copy)]
pub struct SupergraphComposer;

impl SupergraphComposer {
    /// Checks the composition rules over `subgraphs`; the result does not depend on their order.
    ///
    /// # Errors
    ///
    /// Every broken rule, as [`CompositionErrors`] in their deterministic order.
    pub fn compose(subgraphs: &[SubgraphSchema]) -> Result<(), CompositionErrors> {
        let mut errors = graph_names::conflicts(subgraphs);
        errors.extend(type_rules::mismatches(subgraphs));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(CompositionErrors::new(errors))
        }
    }
}

#[cfg(test)]
mod tests;
