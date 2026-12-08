//! The composition of Federation v2 subgraphs into one supergraph (ADR 0034): the rules that
//! refuse subgraphs which do not compose, and the errors that name each rule, subgraph and
//! coordinate.
//!
//! The rules are stricter than the reference composition, so that every composed supergraph is
//! satisfiable without a satisfiability checker:
//!
//! - the definition and type rules: one kind per type name, identical shared enums, inputs,
//!   scalars, unions and interfaces, identical types and arguments of a field that several
//!   subgraphs define, and one graph name per subgraph;
//! - the sharing rules: a field of an object that several subgraphs resolve is `@shareable` in
//!   each of them, unless it is a key field of an entity, and a root field is resolved by one
//!   subgraph only, `@shareable` or not;
//! - the entity and key rules: one key field set per entity, a resolvable key in every subgraph
//!   that adds fields beyond the key, and `@external` on key fields only;
//! - the reference rule: every named type that a field, argument, input field, interface or union
//!   references is defined in that subgraph or is a built-in scalar;
//! - the reserved-name rule: no subgraph defines or references a `join__` or `link__` name, a type
//!   of the subgraph protocol (`_Any`, `_Entity`, `_Service`, `FieldSet`) or one of its root fields
//!   (`_entities`, `_service`), so the printed supergraph holds one definition of each router
//!   control type, the printer's own.
//!
//! A composition that breaks no rule yields a [`ComposedSupergraph`]: the subgraphs and the owner
//! set of every field coordinate, which the printed supergraph builds on.

mod composed;
mod entity_rules;
mod graph_names;
mod reserved_names;
mod sharing_rules;
mod type_references;
mod type_rules;
mod types;

pub use composed::ComposedSupergraph;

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
    /// A field of an object that is no key field is resolved by several subgraphs without
    /// `@shareable` in each of them.
    InvalidFieldSharing,
    /// A root field is resolved by several subgraphs without `@shareable` in each of them.
    RootFieldConflict,
    /// An entity has different key field sets.
    KeyMismatch,
    /// A subgraph adds fields beyond the key to an entity without a resolvable key.
    UnresolvableEntity,
    /// `@external` marks a field that is no field of a key of its type in that subgraph.
    ExternalNotKey,
    /// Several subgraphs have the same `join__Graph` value.
    GraphNameConflict,
    /// The printed supergraph is larger than 8 MiB.
    SupergraphTooLarge,
    /// A subgraph defines or references a name that the supergraph reserves for itself.
    ReservedName,
    /// A subgraph references a named type that it does not define and that is no built-in scalar.
    UndefinedType,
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
            Self::InvalidFieldSharing => "INVALID_FIELD_SHARING",
            Self::RootFieldConflict => "ROOT_FIELD_CONFLICT",
            Self::KeyMismatch => "KEY_MISMATCH",
            Self::UnresolvableEntity => "UNRESOLVABLE_ENTITY",
            Self::ExternalNotKey => "EXTERNAL_NOT_KEY",
            Self::GraphNameConflict => "GRAPH_NAME_CONFLICT",
            Self::SupergraphTooLarge => "SUPERGRAPH_TOO_LARGE",
            Self::ReservedName => "RESERVED_NAME",
            Self::UndefinedType => "UNDEFINED_TYPE",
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
    /// such as `Project.name`, an argument such as `Project.tasks(first:)`, a reserved name such as
    /// `join__Graph` or `Query._service`, or `supergraph` for the whole printed supergraph.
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
            CompositionCode::InvalidFieldSharing => format!(
                "The field {coordinate} is resolved by the subgraphs {subgraphs} and must be @shareable in each of them."
            ),
            CompositionCode::RootFieldConflict => format!(
                "The root field {coordinate} is resolved by the subgraphs {subgraphs}; a root field is resolved by one subgraph only."
            ),
            CompositionCode::KeyMismatch => format!(
                "The entity {coordinate} has different key field sets in the subgraphs {subgraphs}."
            ),
            CompositionCode::UnresolvableEntity => format!(
                "The subgraphs {subgraphs} add fields to the entity {coordinate} without a resolvable key."
            ),
            CompositionCode::ExternalNotKey => format!(
                "The field {coordinate} is @external in the subgraphs {subgraphs} but is no key field."
            ),
            CompositionCode::GraphNameConflict => {
                format!("The subgraphs {subgraphs} have the same graph name {coordinate}.")
            }
            CompositionCode::SupergraphTooLarge => {
                format!("The {coordinate} of the subgraphs {subgraphs} is larger than 8 MiB.")
            }
            CompositionCode::ReservedName => format!(
                "The subgraphs {subgraphs} use the name {coordinate}, which the supergraph reserves for itself."
            ),
            CompositionCode::UndefinedType => format!(
                "The subgraphs {subgraphs} reference the type {coordinate}, which they do not define."
            ),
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
    /// Checks the composition rules over `subgraphs` and composes them; neither the result nor
    /// the errors depend on their order.
    ///
    /// # Errors
    ///
    /// Every broken rule, as [`CompositionErrors`] in their deterministic order.
    pub fn compose(subgraphs: &[SubgraphSchema]) -> Result<ComposedSupergraph, CompositionErrors> {
        let types = types::by_name(subgraphs);
        let mut errors = graph_names::conflicts(subgraphs);
        errors.extend(reserved_names::violations(subgraphs));
        errors.extend(type_references::violations(subgraphs));
        errors.extend(type_rules::mismatches(subgraphs));
        errors.extend(sharing_rules::violations(&types));
        errors.extend(entity_rules::violations(&types));
        errors.extend(entity_rules::external_violations(subgraphs));
        if errors.is_empty() {
            Ok(ComposedSupergraph::new(subgraphs, &types))
        } else {
            Err(CompositionErrors::new(errors))
        }
    }
}

#[cfg(test)]
mod tests;
