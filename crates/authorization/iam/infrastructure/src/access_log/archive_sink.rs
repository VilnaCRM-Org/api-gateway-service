//! The archive line of a decision: what the log collector of the cluster copies to the locked
//! archive (Story 16.15; the contract is `docs/edge-and-logs.md` of bootstrap-infrastructure).

use std::io::Write;
use std::sync::Arc;

use iam_domain::{AccessEntry, AccessLane, AccessLogSink, AccessRecord, SubjectKind};
use serde_json::{Map, Value, json};
use shared_domain::Uuid;

use super::stdout_sink::StdoutAccessLogSink;

/// The longest method that is written: a client chooses it.
const MAX_OPERATION: usize = 64;

/// Writes one short line per entry of either lane to its writer, then hands the entry to `inner`.
///
/// The collector recognises the line by `audit_event` on its top level. The value names the lane,
/// so that an object of the archive holds both and a reader can tell them apart.
#[derive(Debug)]
pub struct ArchiveLineSink<W: Write + Send + std::fmt::Debug = std::io::Stdout> {
    lines: StdoutAccessLogSink<W>,
    inner: Arc<dyn AccessLogSink>,
}

impl<W: Write + Send + std::fmt::Debug> ArchiveLineSink<W> {
    /// A sink that writes the archive lines to `lines` and every entry to `inner`.
    #[must_use]
    pub fn new(lines: StdoutAccessLogSink<W>, inner: Arc<dyn AccessLogSink>) -> Self {
        Self { lines, inner }
    }
}

impl<W: Write + Send + std::fmt::Debug> AccessLogSink for ArchiveLineSink<W> {
    fn write(&self, lane: AccessLane, entry: &AccessEntry) {
        self.lines.write_line(archive_line(lane, entry));
        self.inner.write(lane, entry);
    }

    fn acknowledged_audit(&self) -> Option<u64> {
        self.inner.acknowledged_audit()
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// The archive line of `entry`, without the line break.
///
/// It holds no path and no host. The contract takes an address, so the line has the first address of
/// the network of the client, which names nobody. The collector drops a field that its contract does not
/// name, which today are `decision_id`, `route_id`, `status` and `count`.
#[must_use]
pub fn archive_line(lane: AccessLane, entry: &AccessEntry) -> String {
    let mut fields = Map::new();
    match entry {
        AccessEntry::Record(record) => {
            put(&mut fields, "audit_event", event(lane, "decision"));
            put(&mut fields, "outcome", record.decision.as_str());
            put(&mut fields, "reason", record.reason.as_str());
            put(&mut fields, "decision_id", record.decision_id.to_string());
            put(&mut fields, "status", record.status);
            put_some(&mut fields, "operation", operation(&record.method));
            put_some(&mut fields, "user_id", user_id(record));
            put_some(&mut fields, "trace_id", trace_id(record));
            put_some(
                &mut fields,
                "route_id",
                record.route_id.map(|id| id.to_string()),
            );
            put_some(
                &mut fields,
                "source_address",
                record
                    .client_network
                    .map(|network| network.first_address().to_string()),
            );
        }
        AccessEntry::Aggregate(aggregate) => {
            put(&mut fields, "audit_event", event(lane, "aggregate"));
            put(&mut fields, "reason", aggregate.reason.as_str());
            put(&mut fields, "status", aggregate.status);
            put(&mut fields, "count", aggregate.count);
            put_some(
                &mut fields,
                "route_id",
                aggregate.route_id.map(|id| id.to_string()),
            );
        }
    }
    Value::Object(fields).to_string()
}

fn event(lane: AccessLane, what: &str) -> String {
    format!("{}.{what}", lane.as_str())
}

fn put(fields: &mut Map<String, Value>, name: &str, value: impl Into<Value>) {
    fields.insert(name.to_owned(), value.into());
}

fn put_some(fields: &mut Map<String, Value>, name: &str, value: Option<String>) {
    if let Some(value) = value {
        fields.insert(name.to_owned(), json!(value));
    }
}

/// The method, when it is a plain word: the contract allows letters and `_`, and never a path.
fn operation(method: &str) -> Option<String> {
    let plain = method.len() <= MAX_OPERATION && method.bytes().all(|b| b.is_ascii_alphabetic());
    (plain && !method.is_empty()).then(|| method.to_owned())
}

/// The id of the user; the name of a service or of any other subject is not an id of a person.
fn user_id(record: &AccessRecord) -> Option<String> {
    record
        .subject_id
        .clone()
        .filter(|id| record.subject_kind == Some(SubjectKind::User) && Uuid::parse(id).is_ok())
}

/// The request id as 32 hexadecimal digits; a request id in another form is left out.
fn trace_id(record: &AccessRecord) -> Option<String> {
    let digits = record
        .request_id
        .as_deref()?
        .replace('-', "")
        .to_ascii_lowercase();
    let hexadecimal = digits.len() == 32 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    hexadecimal.then_some(digits)
}

#[cfg(test)]
mod tests;
