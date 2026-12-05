//! The printer of fields, arguments, input fields and enum values, and of GraphQL strings.

use std::collections::BTreeMap;

use crate::federation::subgraph::{SubgraphField, SubgraphInputValue, SubgraphType};

/// One subgraph's definition of a type, with the subgraph's `join__Graph` value.
pub(super) type Contributor<'a> = (String, &'a SubgraphType);

/// One subgraph's definition of a field, with the subgraph's `join__Graph` value.
type FieldDefinition<'a> = (&'a str, &'a SubgraphField);

/// The fields of an object or interface sorted by name, one line each.
///
/// A field that every contributor resolves carries no `@join__field`; any other field carries one
/// `@join__field` per subgraph that defines it, with `external: true` where it is `@external`.
pub(super) fn object_fields(contributors: &[Contributor<'_>]) -> String {
    let mut fields: BTreeMap<&str, Vec<FieldDefinition<'_>>> = BTreeMap::new();
    for (graph, definition) in contributors {
        for field in &definition.fields {
            fields
                .entry(field.name.as_str())
                .or_default()
                .push((graph.as_str(), field));
        }
    }
    fields
        .values()
        .filter_map(|definitions| field_line(definitions, contributors.len()))
        .collect()
}

/// The line of one field from its definitions, sorted by graph value.
fn field_line(definitions: &[FieldDefinition<'_>], contributor_count: usize) -> Option<String> {
    let (_, field) = definitions.first()?;
    Some(format!(
        "  {}{}: {}{}\n",
        field.name,
        arguments(&field.arguments),
        field.type_ref,
        join_fields(definitions, contributor_count)
    ))
}

/// The `@join__field` directives of a field whose ownership is partial; none for a field that
/// every contributor resolves.
fn join_fields(definitions: &[FieldDefinition<'_>], contributor_count: usize) -> String {
    let owned_by_all = definitions.len() == contributor_count
        && definitions.iter().all(|(_, field)| !field.external);
    if owned_by_all {
        return String::new();
    }
    definitions
        .iter()
        .map(|(graph, field)| {
            if field.external {
                format!(" @join__field(graph: {graph}, external: true)")
            } else {
                format!(" @join__field(graph: {graph})")
            }
        })
        .collect()
}

/// The argument list of a field sorted by name, empty for a field without arguments.
fn arguments(values: &[SubgraphInputValue]) -> String {
    if values.is_empty() {
        return String::new();
    }
    format!("({})", by_name(values).collect::<Vec<_>>().join(", "))
}

/// The fields of an input object sorted by name, one line each.
pub(super) fn input_fields(contributors: &[Contributor<'_>]) -> String {
    let values: Vec<SubgraphInputValue> = contributors
        .iter()
        .flat_map(|(_, definition)| definition.input_fields.iter().cloned())
        .collect();
    by_name(&values)
        .map(|line| format!("  {line}\n"))
        .collect::<Vec<_>>()
        .concat()
}

/// The printed values sorted by name, one per name.
fn by_name(values: &[SubgraphInputValue]) -> impl Iterator<Item = String> {
    values
        .iter()
        .map(|value| (value.name.as_str(), input_value(value)))
        .collect::<BTreeMap<_, _>>()
        .into_values()
}

/// An argument or input field: its name, type and default value.
fn input_value(value: &SubgraphInputValue) -> String {
    value.default_value.as_ref().map_or_else(
        || format!("{}: {}", value.name, value.type_ref),
        |default_value| format!("{}: {} = {default_value}", value.name, value.type_ref),
    )
}

/// The values of an enum sorted by name, each with one `@join__enumValue` per subgraph that
/// defines it.
pub(super) fn enum_values(contributors: &[Contributor<'_>]) -> String {
    let mut values: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (graph, definition) in contributors {
        for value in &definition.members {
            values
                .entry(value.as_str())
                .or_default()
                .push(format!(" @join__enumValue(graph: {graph})"));
        }
    }
    values
        .into_iter()
        .map(|(value, joins)| format!("  {value}{}\n", joins.concat()))
        .collect::<Vec<_>>()
        .concat()
}

/// `text` as a GraphQL string, with `"` and `\` escaped.
pub(super) fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
