//! The rule that every subgraph has its own `join__Graph` value.

use std::collections::BTreeMap;

use super::{CompositionCode, CompositionError};
use crate::federation::subgraph::{SubgraphName, SubgraphSchema};

/// A `GRAPH_NAME_CONFLICT` for every graph value that several subgraphs normalise to.
pub(super) fn conflicts(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    let mut graphs: BTreeMap<String, Vec<SubgraphName>> = BTreeMap::new();
    for schema in subgraphs {
        graphs
            .entry(schema.name.graph_value())
            .or_default()
            .push(schema.name.clone());
    }
    graphs
        .into_iter()
        .filter(|(_, names)| names.len() > 1)
        .map(|(graph, names)| {
            CompositionError::new(CompositionCode::GraphNameConflict, graph, names)
        })
        .collect()
}
