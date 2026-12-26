//! The `LogsQL` and the request URL of a query of the audit lane (Story 16.4, ADR 0038).
//!
//! The collector stores a decision as the text of an ordinary log line, in the stream of the
//! container. A query finds the lines of the lane by their words, takes the JSON apart into fields
//! with the prefix [`PREFIX`], and compares every value as a whole, in the form in which the gateway
//! prints it and as a quoted literal.

use iam_domain::{AccessLogFilter, AccessLogRange};
use shared_domain::Uuid;

use crate::access_log::collected_sink::plain;
use crate::access_log_query::logql::{field_filters, percent_encode, quoted};

/// The path of the query endpoint of `VictoriaLogs`.
const QUERY_PATH: &str = "/select/logsql/query";

/// What the names of the fields of a decision start with, so that none meets a field of the
/// collector, which also names one `kind`.
pub(super) const PREFIX: &str = "r.";

/// The nanoseconds of one microsecond, the precision of `occurred_at`.
const NANOS_PER_MICRO: u64 = 1_000;

/// How much later than its decision a line may be written: the store keeps the time of the line.
const LINE_DELAY_NANOS: u64 = 60_000_000_000;

/// The container whose lines are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Source {
    /// The namespace of the gateway.
    pub(super) namespace: String,
    /// The name of its container.
    pub(super) container: String,
}

/// The `LogsQL` of a search: the lines of `source`, the filters of `filter` and the order of a page.
pub(super) fn search_query(
    source: &Source,
    filter: &AccessLogFilter,
    range: AccessLogRange,
    limit: u32,
) -> String {
    let named = [
        filter
            .decision
            .map(|decision| ("decision", decision.as_str().to_owned())),
        filter
            .upstream
            .as_ref()
            .map(|upstream| ("upstream", upstream.clone())),
    ];
    let fields = named.into_iter().flatten().chain(field_filters(filter));
    query(source, "", fields, range, limit)
}

/// The `LogsQL` of the lookup of one decision. Its id narrows the lines before they are parsed.
pub(super) fn find_query(source: &Source, id: Uuid, range: AccessLogRange) -> String {
    let id = id.to_string();
    let word = format!(" _msg:{}", quoted(&id));
    query(source, &word, [("decision_id", id)], range, 1)
}

/// The newest `limit` decisions of `range` first. The id breaks the tie of equal times: a cursor
/// counts the entries that it skips at one, so every page has to see the same order.
fn query(
    source: &Source,
    words: &str,
    fields: impl IntoIterator<Item = (&'static str, String)>,
    range: AccessLogRange,
    limit: u32,
) -> String {
    let lane = quoted("\"lane\":\"audit\"");
    let fixed = [("kind", "record".to_owned()), ("lane", "audit".to_owned())];
    let conditions: Vec<String> = fixed
        .into_iter()
        .chain(fields)
        .map(|(name, value)| format!("{PREFIX}{name}:={}", quoted(&plain(&value))))
        .collect();
    format!(
        "{{kind=\"app\",namespace={},container={}}} _msg:{lane}{words} \
         | unpack_json from _msg result_prefix \"{PREFIX}\" \
         | filter {} {PREFIX}occurred_at:>={} {PREFIX}occurred_at:<{} \
         | sort by ({PREFIX}occurred_at desc, {PREFIX}decision_id desc) limit {limit} \
         | fields {PREFIX}*",
        quoted(&source.namespace),
        quoted(&source.container),
        conditions.join(" "),
        range.start_nanos().div_ceil(NANOS_PER_MICRO),
        range.until_nanos().div_ceil(NANOS_PER_MICRO),
    )
}

/// The URL of `query` for the lines that can hold a decision of `range`.
pub(super) fn query_url(base: &str, query: &str, range: AccessLogRange) -> String {
    format!(
        "{}{QUERY_PATH}?query={}&start={}&end={}",
        base.trim_end_matches('/'),
        percent_encode(query),
        range.start_nanos(),
        range.until_nanos().saturating_add(LINE_DELAY_NANOS),
    )
}

/// The URL of the health endpoint of `VictoriaLogs`.
pub(super) fn ready_url(base: &str) -> String {
    format!("{}/health", base.trim_end_matches('/'))
}
