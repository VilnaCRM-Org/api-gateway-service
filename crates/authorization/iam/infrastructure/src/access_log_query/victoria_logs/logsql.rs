//! The `LogsQL` and the request URL of a query of the audit lane (Story 16.4).
//!
//! The stream selector is the one of `LogQL`. Every other value is compared as a whole, as a
//! quoted literal, with the field of its name.

use iam_domain::{AccessLogFilter, AccessLogRange};
use shared_domain::Uuid;

use crate::access_log_query::logql::{Labels, field_filters, percent_encode, quoted, selector};

/// The path of the query endpoint of `VictoriaLogs`.
const QUERY_PATH: &str = "/select/logsql/query";

/// The `LogsQL` of a search: the stream selector, the filters of `filter` and the order of a page.
pub(super) fn search_query(labels: &Labels, filter: &AccessLogFilter, limit: u32) -> String {
    let mut query = selector(labels, filter);
    for (name, value) in field_filters(filter) {
        query.push(' ');
        query.push_str(&field(name, &value));
    }
    ordered(&query, limit)
}

/// The `LogsQL` of the lookup of one decision.
pub(super) fn find_query(labels: &Labels, id: Uuid) -> String {
    let all = selector(labels, &AccessLogFilter::default());
    ordered(
        &format!("{all} {}", field("decision_id", &id.to_string())),
        1,
    )
}

/// `query` with its newest `limit` entries first. The id breaks the tie of equal timestamps: a
/// cursor counts the entries that it skips at one, so every page has to see the same order.
fn ordered(query: &str, limit: u32) -> String {
    format!("{query} | sort by (_time desc, decision_id desc) limit {limit}")
}

/// The filter that the field `name` is exactly `value`.
fn field(name: &str, value: &str) -> String {
    format!("{name}:={}", quoted(value))
}

/// The URL of `query` over `range`, which leaves its end out as Loki does.
pub(super) fn query_url(base: &str, query: &str, range: AccessLogRange) -> String {
    format!(
        "{}{QUERY_PATH}?query={}&start={}&end={}",
        base.trim_end_matches('/'),
        percent_encode(query),
        range.start_nanos(),
        range.until_nanos(),
    )
}

/// The URL of the health endpoint of `VictoriaLogs`.
pub(super) fn ready_url(base: &str) -> String {
    format!("{}/health", base.trim_end_matches('/'))
}
