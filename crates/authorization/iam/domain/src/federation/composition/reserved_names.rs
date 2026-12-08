//! The rule that no subgraph uses a name of the supergraph's own namespace: a type named or
//! referenced with the `join__` or `link__` prefix of the `join` v0.3 and `link` v1.0
//! specifications, a type of the subgraph protocol (`_Any`, `_Entity`, `_Service`, `FieldSet`), or a query
//! root field of that protocol (`_entities`, `_service`).
//!
//! The printer writes the `join__` and `link__` definitions itself and never the subgraph
//! protocol, so a subgraph that used one of these names would print a second, subgraph-shaped
//! definition of a router control type, or a reference to one. Names are compared case-sensitively,
//! as GraphQL does. Directive names need no rule: the subgraph model carries no directive
//! definitions and no directive beyond `@key`, `@shareable` and `@external`, and the printer prints
//! only the fixed `join` and `link` directives.

use std::collections::{BTreeMap, BTreeSet};
use std::iter;

use super::{CompositionCode, CompositionError};
use crate::federation::subgraph::{SubgraphName, SubgraphSchema, SubgraphType, SubgraphTypeKind};

/// The prefixes of the `join` and `link` namespaces of the supergraph.
const RESERVED_PREFIXES: [&str; 2] = ["join__", "link__"];

/// The types of the subgraph protocol, which the supergraph never holds. `FieldSet` is the scalar
/// of the `@key` argument: a subgraph parser skips its definition, so a reference to it would
/// dangle.
const PROTOCOL_TYPES: [&str; 4] = ["_Any", "_Entity", "_Service", "FieldSet"];

/// The query root fields of the subgraph protocol, which the supergraph never holds.
const PROTOCOL_ROOT_FIELDS: [&str; 2] = ["_entities", "_service"];

/// A `RESERVED_NAME` for every reserved name, naming each subgraph that uses it.
pub(super) fn violations(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    let mut users: BTreeMap<String, Vec<SubgraphName>> = BTreeMap::new();
    for schema in subgraphs {
        for coordinate in reserved_names(schema) {
            users
                .entry(coordinate)
                .or_default()
                .push(schema.name.clone());
        }
    }
    users
        .into_iter()
        .map(|(coordinate, names)| {
            CompositionError::new(CompositionCode::ReservedName, coordinate, names)
        })
        .collect()
}

/// Whether a type name belongs to the supergraph's own namespace.
pub(super) fn is_reserved(name: &str) -> bool {
    RESERVED_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || PROTOCOL_TYPES.contains(&name)
}

/// The reserved type names a subgraph defines or references, and its protocol root fields as
/// `Query.<field>`.
fn reserved_names(schema: &SubgraphSchema) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = schema
        .types
        .iter()
        .flat_map(|(type_name, definition)| type_names(type_name, definition))
        .filter(|name| is_reserved(name))
        .map(str::to_owned)
        .collect();
    if let Some(query) = schema.types.get(&schema.roots.query) {
        names.extend(
            query
                .fields
                .iter()
                .filter(|field| PROTOCOL_ROOT_FIELDS.contains(&field.name.as_str()))
                .map(|field| format!("Query.{}", field.name)),
        );
    }
    names
}

/// The name of a type and every type name its definition references: its interfaces, the members
/// of a union, and the named types of its fields, their arguments and its input fields.
pub(super) fn type_names<'a>(type_name: &'a str, definition: &'a SubgraphType) -> Vec<&'a str> {
    let members: &[String] = if definition.kind == SubgraphTypeKind::Union {
        &definition.members
    } else {
        &[]
    };
    let field_types = definition.fields.iter().flat_map(|field| {
        iter::once(field.type_ref.as_str()).chain(
            field
                .arguments
                .iter()
                .map(|argument| argument.type_ref.as_str()),
        )
    });
    let input_types = definition
        .input_fields
        .iter()
        .map(|value| value.type_ref.as_str());
    iter::once(type_name)
        .chain(definition.implements.iter().map(String::as_str))
        .chain(members.iter().map(String::as_str))
        .chain(field_types.chain(input_types).map(named_type))
        .collect()
}

/// The named type of a type reference, such as `Project` of `[Project!]!`.
fn named_type(type_ref: &str) -> &str {
    type_ref.trim_matches(|character: char| matches!(character, '[' | ']' | '!'))
}
