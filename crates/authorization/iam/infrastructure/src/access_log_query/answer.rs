//! The answer of a Loki range query read into access log entries (Story 14.3).
//!
//! Loki answers with streams of `[timestamp, line]` pairs, each stream newest first. The line of
//! an entry is the JSON of the decision that the audit sink pushed, so the entry is read from it
//! and not from the metadata, which Loki may or may not repeat as labels. An entry that is not a
//! decision of the gateway makes the whole answer unusable: a record that cannot be read is never
//! dropped silently.

use std::time::{Duration, SystemTime};

use iam_domain::{
    AccessDecision, AccessLogEntry, AccessLogQueryError, AccessRecord, ClientNetwork,
    DecisionReason, SubjectKind,
};
use serde::Deserialize;
use serde_json::Value;
use shared_domain::Uuid;

/// The envelope of the answer of a range query.
#[derive(Debug, Deserialize)]
struct Envelope {
    status: String,
    data: Data,
}

/// The data of the answer.
#[derive(Debug, Deserialize)]
struct Data {
    result: Vec<Stream>,
}

/// One stream of the result: its entries, each a timestamp, a line and perhaps metadata.
#[derive(Debug, Deserialize)]
struct Stream {
    values: Vec<Vec<Value>>,
}

/// The JSON line of a decision, as `render_entry` writes it.
#[derive(Debug, Deserialize)]
pub(super) struct Line {
    pub(super) kind: String,
    pub(super) decision_id: String,
    pub(super) occurred_at: u64,
    pub(super) method: String,
    pub(super) host: String,
    pub(super) route_id: Option<String>,
    pub(super) route_template: Option<String>,
    pub(super) status: u16,
    pub(super) upstream: Option<String>,
    /// Absent from the lines written before the bypass of the router recorded its subgraph.
    #[serde(default)]
    pub(super) subgraph: Option<String>,
    pub(super) latency_us: u64,
    pub(super) bytes_in: u64,
    pub(super) bytes_out: u64,
    pub(super) request_id: Option<String>,
    pub(super) subject_id: Option<String>,
    pub(super) subject_kind: Option<String>,
    pub(super) decision: String,
    pub(super) reason: String,
    pub(super) permission_key: Option<String>,
    pub(super) denied: Vec<String>,
    pub(super) project_id: Option<String>,
    pub(super) policy_version: Option<i64>,
    /// Absent from the lines written before the gateway cut the address of a client to its network.
    #[serde(default)]
    pub(super) client_network: Option<String>,
}

/// The entries of `body`, newest first; entries of equal timestamps keep the order of Loki.
///
/// # Errors
///
/// [`AccessLogQueryError::Unavailable`] when the body is not the answer of a successful query or
/// an entry of it is not a decision.
pub(super) fn entries_of(body: &[u8]) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
    let envelope: Envelope =
        serde_json::from_slice(body).map_err(|_error| AccessLogQueryError::Unavailable)?;
    if envelope.status != "success" {
        return Err(AccessLogQueryError::Unavailable);
    }
    let mut entries = Vec::new();
    for stream in envelope.data.result {
        for value in &stream.values {
            entries.push(entry_of(value)?);
        }
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.timestamp_nanos));
    Ok(entries)
}

/// The entry of one `[timestamp, line, ...]` value.
fn entry_of(value: &[Value]) -> Result<AccessLogEntry, AccessLogQueryError> {
    let unusable = || AccessLogQueryError::Unavailable;
    let timestamp = value
        .first()
        .and_then(Value::as_str)
        .and_then(|text| text.parse::<u64>().ok())
        .ok_or_else(unusable)?;
    let line = value.get(1).and_then(Value::as_str).ok_or_else(unusable)?;
    let line: Line = serde_json::from_str(line).map_err(|_error| unusable())?;
    if line.kind != "record" {
        return Err(unusable());
    }
    Ok(AccessLogEntry {
        timestamp_nanos: timestamp,
        record: record_of(line).ok_or_else(unusable)?,
    })
}

/// The record of a line; none when a value of it is not one that the gateway writes.
pub(super) fn record_of(line: Line) -> Option<AccessRecord> {
    Some(AccessRecord {
        decision_id: Uuid::parse(&line.decision_id).ok()?,
        occurred_at: SystemTime::UNIX_EPOCH.checked_add(Duration::from_micros(line.occurred_at))?,
        method: line.method,
        host: line.host,
        route_id: line.route_id.as_deref().map(Uuid::parse).transpose().ok()?,
        route_template: line.route_template,
        status: line.status,
        upstream: line.upstream,
        subgraph: line.subgraph,
        latency_us: line.latency_us,
        bytes_in: line.bytes_in,
        bytes_out: line.bytes_out,
        request_id: line.request_id,
        subject_id: line.subject_id,
        subject_kind: line
            .subject_kind
            .as_deref()
            .map(SubjectKind::parse)
            .transpose()
            .ok()?,
        decision: AccessDecision::parse(&line.decision)?,
        reason: DecisionReason::parse(&line.reason)?,
        permission_key: line.permission_key,
        denied: line.denied,
        project_id: line
            .project_id
            .as_deref()
            .map(Uuid::parse)
            .transpose()
            .ok()?,
        policy_version: line.policy_version,
        // The collector of the platform may shorten it further, to a text that is no network.
        client_network: line
            .client_network
            .and_then(|network| network.parse::<ClientNetwork>().ok()),
    })
}

#[cfg(test)]
mod tests;
