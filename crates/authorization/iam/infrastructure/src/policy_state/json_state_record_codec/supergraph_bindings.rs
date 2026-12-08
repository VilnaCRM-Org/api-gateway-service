//! The canonical JSON of the bindings that a supergraph manifest carries (Story 8.4): an object
//! keyed by the `join__Graph` value of each bound graph, each value the `path` and the
//! `upstreamId` of its binding. A manifest without a bound graph leaves the member out, so it
//! encodes to the same bytes as a manifest written before the bindings existed.

use iam_domain::{InvalidStateRecord, SubgraphBinding, SubgraphBindings, SubgraphPath, UpstreamId};
use serde_json::{Map, Value};

use super::{Fields, field_error, identifier, member, object, text};

/// The member of the manifest that holds the bindings.
pub(super) const MEMBER: &str = "bindings";

/// The JSON object of `bindings`, keyed by graph value in graph order.
pub(super) fn encode(bindings: &SubgraphBindings) -> Value {
    Value::Object(
        bindings
            .iter()
            .map(|(graph, binding)| {
                let value = object([
                    ("path", Value::String(binding.path.to_string())),
                    ("upstreamId", Value::String(binding.upstream_id.to_string())),
                ]);
                (graph.to_owned(), value)
            })
            .collect::<Map<String, Value>>(),
    )
}

/// The bindings of a manifest record; none when the record leaves the member out, as one written
/// before the bindings existed does.
pub(super) fn decode(fields: &Fields) -> Result<SubgraphBindings, InvalidStateRecord> {
    let Some(value) = fields.get(MEMBER) else {
        return Ok(SubgraphBindings::default());
    };
    let entries = member(value, MEMBER)?
        .iter()
        .map(|(graph, entry)| Ok((graph.clone(), binding(member(entry, MEMBER)?)?)))
        .collect::<Result<Vec<_>, InvalidStateRecord>>()?;
    SubgraphBindings::decoded(entries)
}

/// The binding of one graph: its upstream and its absolute path.
fn binding(fields: &Fields) -> Result<SubgraphBinding, InvalidStateRecord> {
    Ok(SubgraphBinding {
        upstream_id: identifier(fields, "upstreamId", UpstreamId::parse)?,
        path: SubgraphPath::new(&text(fields, "path")?).map_err(|_error| field_error("path"))?,
    })
}

#[cfg(test)]
mod tests;
