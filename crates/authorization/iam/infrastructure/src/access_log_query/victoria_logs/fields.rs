//! The answer of `VictoriaLogs` read into access log entries (Story 16.4).
//!
//! The answer has one JSON object per line, whose values are all strings: the fields of the
//! decision, each with the prefix of the query. A field that was null or empty is absent. An entry
//! that is not a decision of the gateway makes the whole answer unusable, as in Loki.

use std::collections::HashMap;
use std::str::FromStr;

use iam_domain::{AccessLogEntry, AccessLogQueryError};

use super::logsql::PREFIX;
use crate::access_log::collected_sink::{DIGEST_FIELD, restored};
use crate::access_log_query::answer::{Line, record_of};

const NANOS_PER_MICRO: u64 = 1_000;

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
        timestamp_nanos: occurred_at.checked_mul(NANOS_PER_MICRO)?,
        record: record_of(line)?,
    })
}

/// The fields of one entry.
struct Fields(HashMap<String, String>);

impl Fields {
    /// The value as the store has it.
    fn raw(&self, name: &str) -> Option<&str> {
        self.0.get(&format!("{PREFIX}{name}")).map(String::as_str)
    }

    fn text(&self, name: &str) -> Option<String> {
        self.raw(name).map(restored)
    }

    fn required<T: FromStr>(&self, name: &str) -> Option<T> {
        self.raw(name)?.parse().ok()
    }

    /// The value of a field that may be absent.
    fn optional<T: FromStr>(&self, name: &str) -> Result<Option<T>, T::Err> {
        self.raw(name).map(str::parse).transpose()
    }

    /// The line that the gateway printed.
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
            upstream: self.text("upstream"),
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
            denied: serde_json::from_str::<Vec<String>>(self.raw("denied").unwrap_or("[]"))
                .ok()?
                .iter()
                .map(|key| restored(key))
                .collect(),
            project_id: self.text("project_id"),
            policy_version: self.optional("policy_version").ok()?,
            credential_digest_prefix: self.text(DIGEST_FIELD),
            // The collector keeps the network only, such as `203.0.x.x`, which is no address.
            client_address: self.required("client_address"),
        })
    }
}
