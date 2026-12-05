//! The result of a composition that breaks no rule.

use std::collections::{BTreeMap, BTreeSet};

use super::types::{self, TypesByName};
use crate::federation::subgraph::{SubgraphName, SubgraphSchema};

/// Subgraphs that compose, with the owner set of every field coordinate.
///
/// An owner of a coordinate `Type.field` is a subgraph that resolves the field: it defines the
/// field on the type without `@external`. A root field is named after the supergraph's root type
/// (`Query`, `Mutation`, `Subscription`) whatever the subgraph calls it. The value does not depend
/// on the order of the subgraphs given to the composer.
///
/// Only the composer builds the value, so its subgraphs have passed every composition rule,
/// among them the refusal of the names the printed supergraph reserves for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedSupergraph {
    subgraphs: Vec<SubgraphSchema>,
    owners: BTreeMap<String, BTreeSet<SubgraphName>>,
}

impl ComposedSupergraph {
    /// The composition of `subgraphs`, whose types are `types`.
    pub(super) fn new(subgraphs: &[SubgraphSchema], types: &TypesByName<'_>) -> Self {
        let mut sorted = subgraphs.to_vec();
        sorted.sort_by(|left, right| left.name.cmp(&right.name));
        Self {
            subgraphs: sorted,
            owners: owners(types),
        }
    }

    /// The subgraphs, sorted by name.
    #[must_use]
    pub fn subgraphs(&self) -> &[SubgraphSchema] {
        &self.subgraphs
    }

    /// The subgraphs that resolve the field `coordinate`, such as `Role.id`; `None` for a
    /// coordinate that no subgraph resolves.
    #[must_use]
    pub fn owners(&self, coordinate: &str) -> Option<&BTreeSet<SubgraphName>> {
        self.owners.get(coordinate)
    }

    /// Every type of the subgraphs by its name in the supergraph, with the definition of each
    /// subgraph that defines it, in the order of the subgraphs.
    pub(crate) fn types(&self) -> TypesByName<'_> {
        types::by_name(&self.subgraphs)
    }

    /// The owner set of every field coordinate, sorted by coordinate.
    #[must_use]
    pub const fn owners_by_coordinate(&self) -> &BTreeMap<String, BTreeSet<SubgraphName>> {
        &self.owners
    }
}

/// The subgraphs that resolve each field of an object or interface, by coordinate.
fn owners(types: &TypesByName<'_>) -> BTreeMap<String, BTreeSet<SubgraphName>> {
    let mut owners: BTreeMap<String, BTreeSet<SubgraphName>> = BTreeMap::new();
    for (type_name, definitions) in types {
        for (subgraph, definition) in definitions {
            for field in definition.fields.iter().filter(|field| !field.external) {
                owners
                    .entry(format!("{type_name}.{}", field.name))
                    .or_default()
                    .insert((*subgraph).clone());
            }
        }
    }
    owners
}
