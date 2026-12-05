//! The bindings of the graphs of the active supergraph to gateway upstreams, which the supergraph
//! manifest carries (ADR 0034, Story 8.4), so that a gateway resolves the upstream and the path of a
//! graph from its snapshot without a database read.

use std::collections::BTreeMap;

use crate::error::InvalidStateRecord;
use crate::federation::registration::SubgraphBinding;
use crate::federation::subgraph::SubgraphName;

/// The field of the manifest that holds the bindings.
const FIELD: &str = "bindings";

/// The binding of every bound graph of a supergraph, by the value of the graph in the supergraph's
/// `join__Graph` enum (`STUB` for the service `stub`). A graph without an entry is unbound.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubgraphBindings(BTreeMap<String, SubgraphBinding>);

impl SubgraphBindings {
    /// The bindings of the registrations whose graph the supergraph `sdl` lists in its
    /// `join__Graph` enum; a bound registration whose service takes no part in the supergraph is
    /// left out.
    #[must_use]
    pub fn of<I>(sdl: &str, registrations: I) -> Self
    where
        I: IntoIterator<Item = (SubgraphName, SubgraphBinding)>,
    {
        Self(
            registrations
                .into_iter()
                .filter(|(subgraph, _binding)| lists_graph(sdl, subgraph))
                .map(|(subgraph, binding)| (subgraph.graph_value(), binding))
                .collect(),
        )
    }

    /// The bindings a manifest record holds, by graph value.
    ///
    /// # Errors
    ///
    /// [`InvalidStateRecord::Field`] of `bindings` for a graph value that is empty or holds a
    /// character other than an upper-case ASCII letter, a digit or `_`.
    pub fn decoded<I>(entries: I) -> Result<Self, InvalidStateRecord>
    where
        I: IntoIterator<Item = (String, SubgraphBinding)>,
    {
        entries
            .into_iter()
            .map(|(graph, binding)| {
                if is_graph_value(&graph) {
                    Ok((graph, binding))
                } else {
                    Err(InvalidStateRecord::Field { field: FIELD })
                }
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// The binding of the graph whose `join__Graph` value is `graph`; none for an unbound graph.
    #[must_use]
    pub fn get(&self, graph: &str) -> Option<&SubgraphBinding> {
        self.0.get(graph)
    }

    /// Every binding with the value of its graph, in graph order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &SubgraphBinding)> {
        self.0
            .iter()
            .map(|(graph, binding)| (graph.as_str(), binding))
    }

    /// Whether no graph is bound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Display for SubgraphBindings {
    /// Every binding as `GRAPH=<upstream id><path>`, in graph order, separated by `,`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut separator = "";
        for (graph, binding) in &self.0 {
            write!(
                f,
                "{separator}{graph}={}{}",
                binding.upstream_id, binding.path
            )?;
            separator = ",";
        }
        Ok(())
    }
}

/// Whether the supergraph `sdl` lists `subgraph` in its `join__Graph` enum, as the printer writes
/// it: its graph value, then `@join__graph` with the name of its service.
fn lists_graph(sdl: &str, subgraph: &SubgraphName) -> bool {
    let value = format!(
        "\n  {} @join__graph(name: \"{}\", ",
        subgraph.graph_value(),
        subgraph.service()
    );
    sdl.contains(&value)
}

/// Whether `graph` can be the value of a graph in the `join__Graph` enum.
fn is_graph_value(graph: &str) -> bool {
    !graph.is_empty()
        && graph
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
mod tests;
