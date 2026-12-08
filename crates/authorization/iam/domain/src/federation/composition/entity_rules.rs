//! The entity and key rules: one key field set per entity, a resolvable key in every subgraph
//! that adds fields beyond the key, and `@external` on key fields only.

use std::collections::BTreeSet;

use super::types::{Contribution, TypesByName, key_fields, one_kind, own_key_fields};
use super::{CompositionCode, CompositionError};
use crate::federation::subgraph::{SubgraphName, SubgraphSchema, SubgraphType};

/// The key errors of every entity, by type name.
pub(super) fn violations(types: &TypesByName<'_>) -> Vec<CompositionError> {
    types
        .iter()
        .filter(|(_, definitions)| one_kind(definitions))
        .filter_map(|(type_name, definitions)| entity_violation(type_name, definitions))
        .collect()
}

/// A `KEY_MISMATCH` when the entity has several key field sets, otherwise an
/// `UNRESOLVABLE_ENTITY` naming every subgraph that adds fields without a resolvable key; nothing
/// for a type without keys.
fn entity_violation(type_name: &str, definitions: &[Contribution<'_>]) -> Option<CompositionError> {
    let field_sets: BTreeSet<&str> = definitions
        .iter()
        .flat_map(|(_, definition)| definition.keys.iter().map(|key| key.fields.as_str()))
        .collect();
    let mut sets = field_sets.into_iter();
    let key = sets.next()?;
    if sets.next().is_some() {
        let keyed = definitions
            .iter()
            .filter(|(_, definition)| !definition.keys.is_empty());
        return Some(CompositionError::new(
            CompositionCode::KeyMismatch,
            type_name.to_owned(),
            subgraphs(keyed),
        ));
    }
    let key = key_fields(key);
    let unresolvable: Vec<SubgraphName> = subgraphs(
        definitions
            .iter()
            .filter(|(_, definition)| adds_fields_unresolvably(definition, &key)),
    );
    (!unresolvable.is_empty()).then(|| {
        CompositionError::new(
            CompositionCode::UnresolvableEntity,
            type_name.to_owned(),
            unresolvable,
        )
    })
}

/// Whether the definition resolves a field beyond the key and has no resolvable key.
fn adds_fields_unresolvably(definition: &SubgraphType, key: &BTreeSet<&str>) -> bool {
    definition
        .fields
        .iter()
        .any(|field| !field.external && !key.contains(field.name.as_str()))
        && !definition.keys.iter().any(|candidate| candidate.resolvable)
}

/// The subgraphs of the definitions.
fn subgraphs<'a>(definitions: impl Iterator<Item = &'a Contribution<'a>>) -> Vec<SubgraphName> {
    definitions
        .map(|(subgraph, _)| (*subgraph).clone())
        .collect()
}

/// An `EXTERNAL_NOT_KEY` for every `@external` field that is no field of a key of its type in its
/// subgraph.
pub(super) fn external_violations(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    subgraphs
        .iter()
        .flat_map(|schema| {
            schema.types.iter().flat_map(|(type_name, definition)| {
                external_fields(&schema.name, type_name, definition)
            })
        })
        .collect()
}

/// The `EXTERNAL_NOT_KEY` errors of one type of one subgraph.
fn external_fields(
    subgraph: &SubgraphName,
    type_name: &str,
    definition: &SubgraphType,
) -> Vec<CompositionError> {
    let keys = own_key_fields(definition);
    definition
        .fields
        .iter()
        .filter(|field| field.external && !keys.contains(field.name.as_str()))
        .map(|field| {
            CompositionError::new(
                CompositionCode::ExternalNotKey,
                format!("{type_name}.{}", field.name),
                vec![subgraph.clone()],
            )
        })
        .collect()
}
