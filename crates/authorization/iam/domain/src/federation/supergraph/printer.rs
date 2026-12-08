//! The printer of the schema definition, the `join__Graph` enum and every type of the supergraph.
//!
//! The `join__` and `link__` definitions are the printer's own and are printed once. No subgraph
//! type can repeat or reference one of them, nor a type or root field of the subgraph protocol
//! (`_Any`, `_Entity`, `_Service`, `_entities`, `_service`): a [`ComposedSupergraph`] exists only
//! as the result of a composition, which refuses every such name with `RESERVED_NAME`, so the
//! printer needs no check of its own that could never fail.

use std::collections::{BTreeMap, BTreeSet};

use super::SupergraphPrintError;
use super::definitions::{DIRECTIVES, LINK_TYPES, SCHEMA_LINKS};
use super::fields::{Contributor, enum_values, input_fields, object_fields, quoted};
use crate::federation::composition::ComposedSupergraph;
use crate::federation::subgraph::{SubgraphName, SubgraphType, SubgraphTypeKind};

/// The root operations and the names of their types in the supergraph.
const ROOT_OPERATIONS: [(&str, &str); 3] = [
    ("query", "Query"),
    ("mutation", "Mutation"),
    ("subscription", "Subscription"),
];

/// One `join__Graph` value: the graph value, the subgraph and its routing URL.
type Graph<'a> = (String, &'a SubgraphName, &'a str);

/// The SDL of `composed`, every section separated by a blank line and ended by a line break.
pub(super) fn print(
    composed: &ComposedSupergraph,
    routing_urls: &BTreeMap<SubgraphName, String>,
) -> Result<String, SupergraphPrintError> {
    let graphs = graphs(composed, routing_urls)?;
    let types = composed.types();
    let mut sections = vec![
        schema_definition(&types.keys().copied().collect()),
        DIRECTIVES.to_owned(),
        graph_enum(&graphs),
        LINK_TYPES.to_owned(),
    ];
    sections.extend(types.iter().filter_map(|(type_name, definitions)| {
        let mut contributors: Vec<Contributor<'_>> = definitions
            .iter()
            .map(|(subgraph, definition)| (subgraph.graph_value(), *definition))
            .collect();
        contributors.sort_by(|left, right| left.0.cmp(&right.0));
        print_type(type_name, &contributors)
    }));
    Ok(format!("{}\n", sections.join("\n\n")))
}

/// The graph of every subgraph, sorted by graph value; an error names the first subgraph, by
/// name, without a routing URL.
fn graphs<'a>(
    composed: &'a ComposedSupergraph,
    routing_urls: &'a BTreeMap<SubgraphName, String>,
) -> Result<Vec<Graph<'a>>, SupergraphPrintError> {
    let mut graphs = composed
        .subgraphs()
        .iter()
        .map(|schema| {
            routing_urls
                .get(&schema.name)
                .map(|url| (schema.name.graph_value(), &schema.name, url.as_str()))
                .ok_or_else(|| SupergraphPrintError::MissingRoutingUrl(schema.name.clone()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    graphs.sort();
    Ok(graphs)
}

/// The schema definition with its `@link` directives and the root operations the supergraph has.
fn schema_definition(type_names: &BTreeSet<&str>) -> String {
    let operations = ROOT_OPERATIONS
        .iter()
        .filter(|(_, root)| type_names.contains(root))
        .map(|(operation, root)| format!("  {operation}: {root}\n"))
        .collect::<Vec<_>>()
        .concat();
    format!("{SCHEMA_LINKS}\n{{\n{operations}}}")
}

/// The `join__Graph` enum with the name and routing URL of every subgraph.
fn graph_enum(graphs: &[Graph<'_>]) -> String {
    let values = graphs
        .iter()
        .map(|(value, subgraph, url)| {
            format!(
                "  {value} @join__graph(name: {}, url: {})\n",
                quoted(subgraph.service().as_str()),
                quoted(url)
            )
        })
        .collect::<Vec<_>>()
        .concat();
    format!("enum join__Graph {{\n{values}}}")
}

/// One type of the supergraph from the definitions of its contributors, sorted by graph value.
fn print_type(type_name: &str, contributors: &[Contributor<'_>]) -> Option<String> {
    let kind = contributors.first()?.1.kind;
    let joins = join_types(contributors);
    Some(match kind {
        SubgraphTypeKind::Scalar => format!("scalar {type_name}{joins}"),
        SubgraphTypeKind::Object => composite("type", type_name, contributors),
        SubgraphTypeKind::Interface => composite("interface", type_name, contributors),
        SubgraphTypeKind::Union => union(type_name, contributors),
        SubgraphTypeKind::Enum => format!(
            "enum {type_name}{joins} {{\n{}}}",
            enum_values(contributors)
        ),
        SubgraphTypeKind::InputObject => format!(
            "input {type_name}{joins} {{\n{}}}",
            input_fields(contributors)
        ),
    })
}

/// One `@join__type` per contributor without a key, one per key of a contributor with keys.
fn join_types(contributors: &[Contributor<'_>]) -> String {
    contributors
        .iter()
        .flat_map(|(graph, definition)| join_type(graph, definition))
        .collect()
}

/// The `@join__type` directives of one contributor.
fn join_type(graph: &str, definition: &SubgraphType) -> Vec<String> {
    if definition.keys.is_empty() {
        return vec![format!(" @join__type(graph: {graph})")];
    }
    definition
        .keys
        .iter()
        .map(|key| {
            let resolvable = if key.resolvable {
                ""
            } else {
                ", resolvable: false"
            };
            format!(
                " @join__type(graph: {graph}, key: {}{resolvable})",
                quoted(&key.fields)
            )
        })
        .collect()
}

/// An object or interface: its interfaces, its `@join__type` and `@join__implements` directives
/// and its fields.
fn composite(keyword: &str, type_name: &str, contributors: &[Contributor<'_>]) -> String {
    let interfaces: BTreeSet<&str> = contributors
        .iter()
        .flat_map(|(_, definition)| definition.implements.iter().map(String::as_str))
        .collect();
    let implements = if interfaces.is_empty() {
        String::new()
    } else {
        format!(
            " implements {}",
            interfaces.into_iter().collect::<Vec<_>>().join(" & ")
        )
    };
    let joins: String = contributors
        .iter()
        .flat_map(|(graph, definition)| {
            sorted(&definition.implements)
                .into_iter()
                .map(move |interface| {
                    format!(
                        " @join__implements(graph: {graph}, interface: {})",
                        quoted(interface)
                    )
                })
        })
        .collect();
    format!(
        "{keyword} {type_name}{implements}{}{joins} {{\n{}}}",
        join_types(contributors),
        object_fields(contributors)
    )
}

/// A union: its `@join__type` and `@join__unionMember` directives and its members.
fn union(type_name: &str, contributors: &[Contributor<'_>]) -> String {
    let members: BTreeSet<&str> = contributors
        .iter()
        .flat_map(|(_, definition)| definition.members.iter().map(String::as_str))
        .collect();
    let joins: String = contributors
        .iter()
        .flat_map(|(graph, definition)| {
            sorted(&definition.members).into_iter().map(move |member| {
                format!(
                    " @join__unionMember(graph: {graph}, member: {})",
                    quoted(member)
                )
            })
        })
        .collect();
    format!(
        "union {type_name}{}{joins} = {}",
        join_types(contributors),
        members.into_iter().collect::<Vec<_>>().join(" | ")
    )
}

/// The names, sorted and without duplicates.
fn sorted(names: &[String]) -> BTreeSet<&str> {
    names.iter().map(String::as_str).collect()
}
