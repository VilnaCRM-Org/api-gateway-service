//! The definition and type rules: one kind per type name, identical shared enums, inputs,
//! scalars, unions and interfaces, and identical types and arguments of a shared field.

use std::collections::{BTreeMap, BTreeSet};

use super::{CompositionCode, CompositionError};
use crate::federation::subgraph::{
    SubgraphField, SubgraphName, SubgraphSchema, SubgraphType, SubgraphTypeKind,
};

/// One subgraph's definition of a type or a field.
type Contribution<'a, T> = (&'a SubgraphName, &'a T);

/// The comparable part of a type definition: what must be identical where the type is shared.
#[derive(Debug, Default, PartialEq, Eq)]
struct Shape<'a> {
    /// The members of a union or the values of an enum.
    members: BTreeSet<&'a str>,
    /// The fields of an input object with their type and default value.
    input_fields: BTreeSet<(&'a str, &'a str, Option<&'a str>)>,
    /// The interfaces an interface implements.
    implements: BTreeSet<&'a str>,
    /// The field names of an interface.
    fields: BTreeSet<&'a str>,
}

/// The errors of every type that several subgraphs define, by type name.
pub(super) fn mismatches(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    let mut types: BTreeMap<&str, Vec<Contribution<'_, SubgraphType>>> = BTreeMap::new();
    for schema in subgraphs {
        for (type_name, definition) in &schema.types {
            types
                .entry(type_name.as_str())
                .or_default()
                .push((&schema.name, definition));
        }
    }
    types
        .into_iter()
        .flat_map(|(type_name, definitions)| type_mismatches(type_name, &definitions))
        .collect()
}

/// A kind mismatch alone, or the definition and field mismatches of a type of one kind.
fn type_mismatches(
    type_name: &str,
    definitions: &[Contribution<'_, SubgraphType>],
) -> Vec<CompositionError> {
    if !all_equal(definitions.iter().map(|(_, definition)| definition.kind)) {
        return vec![CompositionError::new(
            CompositionCode::TypeKindMismatch,
            type_name.to_owned(),
            contributors(definitions),
        )];
    }
    let mut errors = field_mismatches(type_name, definitions);
    if !all_equal(definitions.iter().map(|(_, definition)| shape(definition))) {
        errors.push(CompositionError::new(
            CompositionCode::DefinitionMismatch,
            type_name.to_owned(),
            contributors(definitions),
        ));
    }
    errors
}

/// What must be identical for a type of its kind; objects may differ between subgraphs.
fn shape(definition: &SubgraphType) -> Shape<'_> {
    match definition.kind {
        SubgraphTypeKind::Scalar | SubgraphTypeKind::Object => Shape::default(),
        SubgraphTypeKind::Enum | SubgraphTypeKind::Union => Shape {
            members: definition.members.iter().map(String::as_str).collect(),
            ..Shape::default()
        },
        SubgraphTypeKind::InputObject => Shape {
            input_fields: definition
                .input_fields
                .iter()
                .map(|value| {
                    (
                        value.name.as_str(),
                        value.type_ref.as_str(),
                        value.default_value.as_deref(),
                    )
                })
                .collect(),
            ..Shape::default()
        },
        SubgraphTypeKind::Interface => Shape {
            implements: definition.implements.iter().map(String::as_str).collect(),
            fields: definition
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect(),
            ..Shape::default()
        },
    }
}

/// The type and argument mismatches of every field of the type, by field name.
fn field_mismatches(
    type_name: &str,
    definitions: &[Contribution<'_, SubgraphType>],
) -> Vec<CompositionError> {
    let mut fields: BTreeMap<&str, Vec<Contribution<'_, SubgraphField>>> = BTreeMap::new();
    for (subgraph, definition) in definitions {
        for field in &definition.fields {
            fields
                .entry(field.name.as_str())
                .or_default()
                .push((subgraph, field));
        }
    }
    fields
        .into_iter()
        .flat_map(|(field_name, fields)| {
            shared_field_mismatches(&format!("{type_name}.{field_name}"), &fields)
        })
        .collect()
}

/// A type mismatch alone, or the mismatch of every argument of a field.
fn shared_field_mismatches(
    coordinate: &str,
    fields: &[Contribution<'_, SubgraphField>],
) -> Vec<CompositionError> {
    if !all_equal(fields.iter().map(|(_, field)| field.type_ref.as_str())) {
        return vec![CompositionError::new(
            CompositionCode::FieldTypeMismatch,
            coordinate.to_owned(),
            contributors(fields),
        )];
    }
    let signatures: Vec<Signatures<'_>> =
        fields.iter().map(|(_, field)| signatures(field)).collect();
    let arguments: BTreeSet<&str> = signatures
        .iter()
        .flat_map(|signatures| signatures.keys().copied())
        .collect();
    arguments
        .into_iter()
        .filter(|argument| !all_equal(signatures.iter().map(|signatures| signatures.get(argument))))
        .map(|argument| {
            CompositionError::new(
                CompositionCode::ArgumentMismatch,
                format!("{coordinate}({argument}:)"),
                contributors(fields),
            )
        })
        .collect()
}

/// The type and default value of every argument of a field, by argument name.
type Signatures<'a> = BTreeMap<&'a str, (&'a str, Option<&'a str>)>;

/// The signatures of a field's arguments, built once so that the comparison of a field costs a
/// lookup per argument and no scan of the argument list.
fn signatures(field: &SubgraphField) -> Signatures<'_> {
    let mut signatures = Signatures::new();
    for argument in &field.arguments {
        signatures.entry(argument.name.as_str()).or_insert((
            argument.type_ref.as_str(),
            argument.default_value.as_deref(),
        ));
    }
    signatures
}

/// The subgraphs of the definitions.
fn contributors<T>(definitions: &[Contribution<'_, T>]) -> Vec<SubgraphName> {
    definitions
        .iter()
        .map(|(subgraph, _)| (*subgraph).clone())
        .collect()
}

/// Whether every value equals the first.
fn all_equal<T: PartialEq, I: Iterator<Item = T>>(mut values: I) -> bool {
    values
        .next()
        .is_none_or(|first| values.all(|value| value == first))
}
