//! The types of all subgraphs grouped by their name in the supergraph, and the helpers the
//! sharing, entity and owner rules share.

use std::collections::{BTreeMap, BTreeSet};

use crate::federation::subgraph::{RootTypes, SubgraphName, SubgraphSchema, SubgraphType};

/// One subgraph's definition of a type.
pub(super) type Contribution<'a> = (&'a SubgraphName, &'a SubgraphType);

/// The definitions of every type by its name in the supergraph.
pub(super) type TypesByName<'a> = BTreeMap<&'a str, Vec<Contribution<'a>>>;

/// The names of the root operation types in the supergraph.
pub(super) const ROOT_TYPES: [&str; 3] = ["Query", "Mutation", "Subscription"];

/// Every type of every subgraph by its name in the supergraph: a root operation type under
/// `Query`, `Mutation` or `Subscription` whatever the subgraph calls it.
pub(super) fn by_name(subgraphs: &[SubgraphSchema]) -> TypesByName<'_> {
    let mut types = TypesByName::new();
    for schema in subgraphs {
        for (type_name, definition) in &schema.types {
            types
                .entry(supergraph_name(&schema.roots, type_name))
                .or_default()
                .push((&schema.name, definition));
        }
    }
    types
}

/// The name of a subgraph's type in the supergraph.
fn supergraph_name<'a>(roots: &RootTypes, type_name: &'a str) -> &'a str {
    if type_name == roots.query {
        "Query"
    } else if type_name == roots.mutation {
        "Mutation"
    } else if type_name == roots.subscription {
        "Subscription"
    } else {
        type_name
    }
}

/// Whether every definition has the kind of the first; a kind mismatch is reported by the type
/// rules alone.
pub(super) fn one_kind(definitions: &[Contribution<'_>]) -> bool {
    definitions
        .split_first()
        .is_none_or(|((_, first), rest)| rest.iter().all(|(_, other)| other.kind == first.kind))
}

/// The top-level field names of a key field set, such as `id` and `organization` of
/// `id organization { id }`.
pub(super) fn key_fields(field_set: &str) -> BTreeSet<&str> {
    let mut fields = BTreeSet::new();
    let mut depth: usize = 0;
    let mut start = None;
    for (index, character) in field_set.char_indices().chain([(field_set.len(), ' ')]) {
        if character.is_alphanumeric() || character == '_' {
            start.get_or_insert(index);
            continue;
        }
        if let Some(name) = start.take().and_then(|begin| field_set.get(begin..index))
            && depth == 0
        {
            fields.insert(name);
        }
        depth = match character {
            '{' | '(' => depth.saturating_add(1),
            '}' | ')' => depth.saturating_sub(1),
            _ => depth,
        };
    }
    fields
}

/// The top-level fields of every key of a definition.
pub(super) fn own_key_fields(definition: &SubgraphType) -> BTreeSet<&str> {
    definition
        .keys
        .iter()
        .flat_map(|key| key_fields(&key.fields))
        .collect()
}

#[cfg(test)]
mod tests;
