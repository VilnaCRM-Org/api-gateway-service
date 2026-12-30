//! The sink of the ordinary lane: JSON lines on stdout, tailed by Grafana Alloy (FR-50).

use std::io::{Stdout, Write};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use iam_domain::{
    AccessAggregate, AccessEntry, AccessLane, AccessLogSink, AccessRecord, RouteHost,
};
use serde_json::{Map, Value, json};
use shared_logging::scrub::clean;
use shared_logging::{Dependency, DependencyFailure, log_failure};

/// What stands for a host header that is no name of a host.
const NO_HOST: &str = "invalid";

/// Writes every entry as one line of JSON to its writer, stdout by default.
///
/// With a Loki it takes the ordinary lane only: the audit lane goes to the push sink of Story 14.2.
/// A write that fails is logged and the entry is lost: the access log never delays or changes a
/// decision.
#[derive(Debug)]
pub struct StdoutAccessLogSink<W: Write + Send + std::fmt::Debug = Stdout> {
    writer: Mutex<W>,
}

impl StdoutAccessLogSink {
    /// A sink that writes to the standard output of the process.
    #[must_use]
    pub fn new() -> Self {
        Self::to_writer(std::io::stdout())
    }
}

impl Default for StdoutAccessLogSink {
    fn default() -> Self {
        Self::new()
    }
}

impl<W: Write + Send + std::fmt::Debug> StdoutAccessLogSink<W> {
    /// A sink that writes to `writer`.
    #[must_use]
    pub const fn to_writer(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
        }
    }

    /// Writes `line` and a line break. A write that fails is logged and the line is lost.
    pub(super) fn write_line(&self, mut line: String) {
        line.push('\n');
        if let Err(error) = self.append(line.as_bytes()) {
            log_not_written(&error);
        }
    }

    /// Writes `bytes` to the writer under its lock.
    fn append(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(bytes)
    }
}

impl<W: Write + Send + std::fmt::Debug> AccessLogSink for StdoutAccessLogSink<W> {
    fn write(&self, lane: AccessLane, entry: &AccessEntry) {
        self.write_line(render_entry(lane, entry));
    }
}

fn log_not_written(error: &std::io::Error) {
    let failure = DependencyFailure::caused_by("access_log.write", Dependency::FileSystem, error);
    log_failure!(WARN, failure, "an access log entry could not be written");
}

/// The JSON line of `entry`, without the line break.
#[must_use]
pub fn render_entry(lane: AccessLane, entry: &AccessEntry) -> String {
    entry_value(lane, entry).to_string()
}

/// The JSON object of `entry`.
pub(super) fn entry_value(lane: AccessLane, entry: &AccessEntry) -> Value {
    match entry {
        AccessEntry::Record(record) => record_json(lane, record),
        AccessEntry::Aggregate(aggregate) => aggregate_json(lane, aggregate),
    }
}

/// The host that a client asked for. It writes this header as it likes, so what is no name of a host
/// is left out.
fn host_text(host: &str) -> String {
    RouteHost::new(host).map_or_else(|_invalid| NO_HOST.to_owned(), |host| clean(host.as_str()))
}

fn record_json(lane: AccessLane, record: &AccessRecord) -> Value {
    let mut fields = Map::new();
    fields.insert("kind".to_owned(), json!("record"));
    fields.insert("lane".to_owned(), json!(lane.as_str()));
    fields.insert(
        "decision_id".to_owned(),
        json!(record.decision_id.to_string()),
    );
    fields.insert(
        "occurred_at".to_owned(),
        json!(unix_micros(record.occurred_at)),
    );
    fields.insert("method".to_owned(), json!(clean(&record.method)));
    fields.insert("host".to_owned(), json!(host_text(&record.host)));
    fields.insert(
        "route_id".to_owned(),
        json!(record.route_id.map(|id| id.to_string())),
    );
    fields.insert("route_template".to_owned(), json!(record.route_template));
    fields.insert("status".to_owned(), json!(record.status));
    fields.insert("upstream".to_owned(), json!(record.upstream));
    fields.insert("subgraph".to_owned(), json!(record.subgraph));
    fields.insert("latency_us".to_owned(), json!(record.latency_us));
    fields.insert("bytes_in".to_owned(), json!(record.bytes_in));
    fields.insert("bytes_out".to_owned(), json!(record.bytes_out));
    fields.insert(
        "request_id".to_owned(),
        json!(record.request_id.as_deref().map(clean)),
    );
    fields.insert("subject_id".to_owned(), json!(record.subject_id));
    fields.insert(
        "subject_kind".to_owned(),
        json!(record.subject_kind.map(iam_domain::SubjectKind::as_str)),
    );
    fields.insert("decision".to_owned(), json!(record.decision.as_str()));
    fields.insert("reason".to_owned(), json!(record.reason.as_str()));
    fields.insert("permission_key".to_owned(), json!(record.permission_key));
    fields.insert("denied".to_owned(), json!(record.denied));
    fields.insert(
        "project_id".to_owned(),
        json!(record.project_id.map(|id| id.to_string())),
    );
    fields.insert("policy_version".to_owned(), json!(record.policy_version));
    if let Some(client) = record.client_network {
        fields.insert("client_network".to_owned(), json!(client.to_string()));
    }
    Value::Object(fields)
}

fn aggregate_json(lane: AccessLane, aggregate: &AccessAggregate) -> Value {
    json!({
        "kind": "aggregate",
        "lane": lane.as_str(),
        "class": aggregate.class.as_str(),
        "occurred_at": unix_micros(aggregate.window_start),
        "route_id": aggregate.route_id.map(|id| id.to_string()),
        "route_template": aggregate.route_template,
        "status": aggregate.status,
        "reason": aggregate.reason.as_str(),
        "count": aggregate.count,
    })
}

/// The microseconds since the Unix epoch; zero before it.
fn unix_micros(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_micros()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
