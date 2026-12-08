//! The reference rule: every named type that a subgraph references, as the type of a field, an
//! argument or an input field, an implemented interface or a union member, is defined in that
//! subgraph or is a built-in scalar.
//!
//! A reference to a type that no definition backs would print into the supergraph and be refused
//! by the router, so composition refuses it first. A reserved name is left to the reserved-name
//! rule, which reports it, whether or not the subgraph protocol's definition was skipped.

use std::collections::{BTreeMap, BTreeSet};

use super::reserved_names::{is_reserved, type_names};
use super::{CompositionCode, CompositionError};
use crate::federation::subgraph::{SubgraphName, SubgraphSchema};

/// The scalars that every GraphQL schema defines.
const BUILT_IN_SCALARS: [&str; 5] = ["Int", "Float", "String", "Boolean", "ID"];

/// An `UNDEFINED_TYPE` for every referenced type that a subgraph does not define, naming each
/// subgraph that references it.
pub(super) fn violations(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    let mut users: BTreeMap<String, Vec<SubgraphName>> = BTreeMap::new();
    for schema in subgraphs {
        for reference in undefined(schema) {
            users
                .entry(reference)
                .or_default()
                .push(schema.name.clone());
        }
    }
    users
        .into_iter()
        .map(|(reference, names)| {
            CompositionError::new(CompositionCode::UndefinedType, reference, names)
        })
        .collect()
}

/// The referenced type names that the subgraph neither defines nor takes from the built-ins.
fn undefined(schema: &SubgraphSchema) -> BTreeSet<String> {
    schema
        .types
        .iter()
        .flat_map(|(type_name, definition)| type_names(type_name, definition))
        .filter(|name| {
            !schema.types.contains_key(*name)
                && !BUILT_IN_SCALARS.contains(name)
                && !is_reserved(name)
        })
        .map(str::to_owned)
        .collect()
}
