//! The access log for a `VictoriaLogs` that a log collector fills: one JSON line per decision on
//! stdout, for either lane (Story 16.4, ADR 0038).
//!
//! The collector of the platform copies the line into the store as text and cuts out what looks
//! like a credential, for example `token=...`, or everything after `cookie:`. A caller chooses the
//! host and, through the decision API, the keys, so without care it could make the collector cut
//! its own decision into a text that nobody can read back. The values therefore hold no character
//! that such a rule looks for.

use std::io::Write;

use iam_domain::{AccessEntry, AccessLane, AccessLogSink};
use serde_json::{Map, Value};

use super::stdout_sink::{StdoutAccessLogSink, entry_value};

/// The name of the digest prefix in the line. The collector would cut the value of a field whose
/// name holds `credential`.
pub(crate) const DIGEST_FIELD: &str = "caller_digest";

/// What stands for `:` in a value; no value holds it otherwise.
const COLON: char = '|';

/// What stands for a space in a value; no value holds it otherwise.
const SPACE: char = '~';

/// The longest value, in characters: a caller chooses some of them.
const MAX_VALUE: usize = 200;

/// The most denied keys that are written; the container runtime cuts a line at 16 KiB.
const MAX_DENIED: usize = 32;

/// Writes every entry as one line that survives the collector to its writer, stdout by default.
///
/// It acknowledges nothing: nobody tells the gateway whether a line reached the store.
#[derive(Debug)]
pub struct CollectedLineSink<W: Write + Send + std::fmt::Debug = std::io::Stdout> {
    lines: StdoutAccessLogSink<W>,
}

impl<W: Write + Send + std::fmt::Debug> CollectedLineSink<W> {
    /// A sink that writes its lines to `lines`.
    #[must_use]
    pub const fn new(lines: StdoutAccessLogSink<W>) -> Self {
        Self { lines }
    }
}

impl<W: Write + Send + std::fmt::Debug> AccessLogSink for CollectedLineSink<W> {
    fn write(&self, lane: AccessLane, entry: &AccessEntry) {
        self.lines.write_line(collected_line(lane, entry));
    }
}

/// The JSON line of `entry` for the collector, without the line break.
#[must_use]
pub fn collected_line(lane: AccessLane, entry: &AccessEntry) -> String {
    let mut value = entry_value(lane, entry);
    // An entry is always an object.
    value
        .as_object_mut()
        .into_iter()
        .for_each(make_fields_plain);
    value.to_string()
}

/// Gives the digest its name in the line, and every value but the address its plain form.
fn make_fields_plain(fields: &mut Map<String, Value>) {
    if let Some(digest) = fields.remove("credential_digest_prefix") {
        fields.insert(DIGEST_FIELD.to_owned(), digest);
    }
    for (name, field) in fields.iter_mut() {
        if name != "client_address" {
            make_plain(field);
        }
    }
}

/// Replaces the text of `value`, or the texts of a list, with their plain form.
fn make_plain(value: &mut Value) {
    match value {
        Value::String(text) => *text = plain(text),
        Value::Array(items) => {
            let left_out = items.len().saturating_sub(MAX_DENIED);
            items.truncate(MAX_DENIED);
            if left_out > 0 {
                items.push(Value::String(format!("and {left_out} more")));
            }
            items.iter_mut().for_each(make_plain);
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => {}
    }
}

/// `text` with [`COLON`] for `:`, [`SPACE`] for a space and `_` for every other character outside a
/// small set. A query has to look for this form.
pub(crate) fn plain(text: &str) -> String {
    text.chars()
        .take(MAX_VALUE)
        .map(|character| match character {
            ':' => COLON,
            ' ' => SPACE,
            '.' | '_' | '-' | '/' | '{' | '}' => character,
            other if other.is_ascii_alphanumeric() => other,
            _ => '_',
        })
        .collect()
}

/// The text that [`plain`] was given, apart from the characters that it replaced with `_`.
pub(crate) fn restored(text: &str) -> String {
    text.replace(COLON, ":").replace(SPACE, " ")
}

#[cfg(test)]
mod tests;
