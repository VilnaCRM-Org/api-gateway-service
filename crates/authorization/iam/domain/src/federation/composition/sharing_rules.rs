//! The sharing rules: a field of an object that several subgraphs resolve is `@shareable` in each
//! of them unless it is a key field of the entity, and a root field is resolved by one subgraph
//! only, `@shareable` or not, so that it has one owner.

use std::collections::{BTreeMap, BTreeSet};

use super::types::{Contribution, ROOT_TYPES, TypesByName, one_kind, own_key_fields};
use super::{CompositionCode, CompositionError};
use crate::federation::subgraph::{SubgraphField, SubgraphName, SubgraphTypeKind};

/// The sharing errors of every object type, by type name.
pub(super) fn violations(types: &TypesByName<'_>) -> Vec<CompositionError> {
    types
        .iter()
        .filter(|(_, definitions)| is_object(definitions))
        .flat_map(|(type_name, definitions)| type_violations(type_name, definitions))
        .collect()
}

/// Whether the type is an object in every subgraph that defines it.
fn is_object(definitions: &[Contribution<'_>]) -> bool {
    one_kind(definitions)
        && definitions
            .iter()
            .all(|(_, definition)| definition.kind == SubgraphTypeKind::Object)
}

/// The fields of the type that several subgraphs resolve without `@shareable` in each of them,
/// except the key fields of an entity; of a root type, every field that several subgraphs resolve.
fn type_violations(type_name: &str, definitions: &[Contribution<'_>]) -> Vec<CompositionError> {
    let root = ROOT_TYPES.contains(&type_name);
    let code = if root {
        CompositionCode::RootFieldConflict
    } else {
        CompositionCode::InvalidFieldSharing
    };
    let keys: BTreeSet<&str> = definitions
        .iter()
        .flat_map(|(_, definition)| own_key_fields(definition))
        .collect();
    resolved_fields(definitions)
        .into_iter()
        .filter(|(field_name, fields)| !keys.contains(field_name) && !allowed(root, fields))
        .map(|(field_name, fields)| {
            CompositionError::new(
                code,
                format!("{type_name}.{field_name}"),
                fields
                    .into_iter()
                    .map(|(subgraph, _)| subgraph.clone())
                    .collect(),
            )
        })
        .collect()
}

/// The fields each subgraph resolves, that is defines without `@external`, by field name.
fn resolved_fields<'a>(
    definitions: &[Contribution<'a>],
) -> BTreeMap<&'a str, Vec<(&'a SubgraphName, &'a SubgraphField)>> {
    let mut fields: BTreeMap<&str, Vec<(&SubgraphName, &SubgraphField)>> = BTreeMap::new();
    for (subgraph, definition) in definitions {
        for field in definition.fields.iter().filter(|field| !field.external) {
            fields
                .entry(field.name.as_str())
                .or_default()
                .push((subgraph, field));
        }
    }
    fields
}

/// Whether the field may be resolved as it is: a root field by one subgraph, another field by one
/// subgraph or `@shareable` in every subgraph that resolves it.
fn allowed(root: bool, fields: &[(&SubgraphName, &SubgraphField)]) -> bool {
    if root {
        fields.len() < 2
    } else {
        shareable(fields)
    }
}

/// Whether one subgraph resolves the field, or every subgraph marks it `@shareable`.
fn shareable(fields: &[(&SubgraphName, &SubgraphField)]) -> bool {
    fields.len() < 2 || fields.iter().all(|(_, field)| field.shareable)
}
