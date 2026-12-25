//! The answer of `VictoriaLogs` read into access log entries (Story 16.4).
//!
//! The answer has one JSON object per line, whose values are all strings: the fields of the
//! decision, the labels of its stream and `_time`. A field that was null or empty is absent. An
//! entry that is not a decision of the gateway makes the whole answer unusable, as in Loki.

use std::collections::HashMap;
use std::str::FromStr;

use iam_domain::{AccessLogEntry, AccessLogQueryError};

use crate::access_log_query::answer::{Line, record_of};

/// The value of the `upstream` label of an entry that names none; the label replaces the field.
const NO_UPSTREAM: &str = "none";

const NANOS_PER_SECOND: u64 = 1_000_000_000;

const MICROS_PER_SECOND: u64 = 1_000_000;

/// The entries of `body`, in the order of the answer.
///
/// # Errors
///
/// [`AccessLogQueryError::Unavailable`] when a line of the body is not a decision.
pub(super) fn entries_of(body: &[u8]) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
    body.split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| entry_of(line).ok_or(AccessLogQueryError::Unavailable))
        .collect()
}

fn entry_of(line: &[u8]) -> Option<AccessLogEntry> {
    let fields = Fields(serde_json::from_slice(line).ok()?);
    let occurred_at: u64 = fields.required("occurred_at")?;
    let line = fields.line(occurred_at)?;
    if line.kind != "record" {
        return None;
    }
    Some(AccessLogEntry {
        timestamp_nanos: timestamp_of(fields.0.get("_time")?, occurred_at)?,
        record: record_of(line)?,
    })
}

/// The nanoseconds of the RFC 3339 `time` of an entry. Its second is the one of `occurred_at`, the
/// same instant in microseconds, so only the fraction is read from the text.
fn timestamp_of(time: &str, occurred_at: u64) -> Option<u64> {
    let text = time.strip_suffix('Z')?;
    let fraction = text
        .split_once('.')
        .map_or("", |(_second, fraction)| fraction);
    let nanos: u64 = format!("{fraction:0<9}").parse().ok()?;
    occurred_at
        .checked_div(MICROS_PER_SECOND)?
        .checked_mul(NANOS_PER_SECOND)?
        .checked_add(nanos)
}

/// The fields of one entry.
struct Fields(HashMap<String, String>);

impl Fields {
    fn text(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }

    fn required<T: FromStr>(&self, name: &str) -> Option<T> {
        self.0.get(name)?.parse().ok()
    }

    /// The value of a field that may be absent.
    fn optional<T: FromStr>(&self, name: &str) -> Result<Option<T>, T::Err> {
        self.0.get(name).map(|text| text.parse()).transpose()
    }

    /// The line that the gateway pushed.
    fn line(&self, occurred_at: u64) -> Option<Line> {
        Some(Line {
            kind: self.text("kind")?,
            decision_id: self.text("decision_id")?,
            occurred_at,
            method: self.text("method").unwrap_or_default(),
            host: self.text("host").unwrap_or_default(),
            route_id: self.text("route_id"),
            route_template: self.text("route_template"),
            status: self.required("status")?,
            upstream: self.text("upstream").filter(|name| name != NO_UPSTREAM),
            subgraph: self.text("subgraph"),
            latency_us: self.required("latency_us")?,
            bytes_in: self.required("bytes_in")?,
            bytes_out: self.required("bytes_out")?,
            request_id: self.text("request_id"),
            subject_id: self.text("subject_id"),
            subject_kind: self.text("subject_kind"),
            decision: self.text("decision")?,
            reason: self.text("reason")?,
            permission_key: self.text("permission_key"),
            denied: serde_json::from_str(self.0.get("denied").map_or("[]", String::as_str)).ok()?,
            project_id: self.text("project_id"),
            policy_version: self.optional("policy_version").ok()?,
            credential_digest_prefix: self.text("credential_digest_prefix"),
            client_address: self.optional("client_address").ok()?,
        })
    }
}
