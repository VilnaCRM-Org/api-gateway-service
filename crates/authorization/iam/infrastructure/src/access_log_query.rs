//! The adapter that reads access decisions back from Loki (Story 14.3, FR-51, FR-54, NFR-44).
//!
//! [`LokiAccessLogQuery`] builds the `LogQL` of a search from the fixed labels and the structured
//! metadata filters, asks a [`LokiQueryTransport`] for it and reads the entries out of the answer.
//! The transport owns the network, the tenant header and the time a query may take; this adapter
//! owns what is asked and how the answer is understood. A page is never partial: an answer that
//! cannot be read in full is an error.
//!
//! [`VictoriaLogsAccessLogQuery`] answers the same searches from a `VictoriaLogs` (Story 16.4, ADR
//! 0038), over the same transport and with the same pages.

use std::sync::Arc;

use iam_domain::{
    AccessLogEntry, AccessLogQuery, AccessLogQueryError, AccessLogRange, AccessLogSearch,
    MAX_CURSOR_RETURNED, MAX_LOG_READ,
};
use shared_domain::Uuid;

use self::answer::entries_of;
use self::logql::{Labels, find_query, query_url, ready_url, search_query};

pub use self::victoria_logs::VictoriaLogsAccessLogQuery;

mod answer;
mod logql;
mod victoria_logs;

/// What Loki answered to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LokiResponse {
    /// The HTTP status of the answer.
    pub status: u16,
    /// The body of the answer.
    pub body: Vec<u8>,
}

/// Sends one request to Loki; the part of the adapter that touches the network.
///
/// The implementation adds the tenant header, bounds the whole call (connection, answer and body)
/// by `ACCESS_LOG_QUERY_TIMEOUT` and tells a call that took too long from one that could not be
/// made.
#[async_trait::async_trait]
pub trait LokiQueryTransport: std::fmt::Debug + Send + Sync {
    /// Gets `url`.
    ///
    /// # Errors
    ///
    /// [`AccessLogQueryError::Timeout`] when the call takes longer than the query timeout and
    /// [`AccessLogQueryError::Unavailable`] when the connection is refused or breaks.
    async fn get(&self, url: &str) -> Result<LokiResponse, AccessLogQueryError>;
}

/// Reads the decisions of the audit lane from Loki.
#[derive(Debug)]
pub struct LokiAccessLogQuery {
    transport: Arc<dyn LokiQueryTransport>,
    base: String,
    labels: Labels,
}

impl LokiAccessLogQuery {
    /// An adapter that queries the Loki at `base` (a URL such as `http://loki:3100`) for the
    /// entries labelled `app` and `env`, through `transport`.
    #[must_use]
    pub fn new(transport: Arc<dyn LokiQueryTransport>, base: &str, app: &str, env: &str) -> Self {
        Self {
            transport,
            base: base.to_owned(),
            labels: Labels {
                app: app.to_owned(),
                env: env.to_owned(),
            },
        }
    }

    /// The entries that the range query `query` finds, at most `limit`, newest first.
    async fn query(
        &self,
        query: &str,
        range: AccessLogRange,
        limit: u32,
    ) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
        let response = self
            .transport
            .get(&query_url(&self.base, query, range, limit))
            .await?;
        answered(&response)?;
        entries_of(&response.body)
    }

    async fn search_entries(
        &self,
        search: &AccessLogSearch,
    ) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
        let query = search_query(&self.labels, &search.filter);
        let (range, limit) = read_of(search);
        let entries = self.query(&query, range, limit).await?;
        Ok(page_of(search, entries))
    }

    async fn find_entry(&self, id: Uuid) -> Result<Option<AccessLogEntry>, AccessLogQueryError> {
        let Some(range) = AccessLogRange::around(id) else {
            return Ok(None);
        };
        let entries = self.query(&find_query(&self.labels, id), range, 1).await?;
        Ok(entries
            .into_iter()
            .find(|entry| entry.record.decision_id == id))
    }

    async fn probe(&self) -> Result<(), AccessLogQueryError> {
        let response = self.transport.get(&ready_url(&self.base)).await?;
        answered(&response)
    }
}

/// How many entries at the timestamp of its cursor `search` skips.
fn skipped(search: &AccessLogSearch) -> u32 {
    search
        .cursor
        .map_or(0, |cursor| cursor.returned.min(MAX_CURSOR_RETURNED))
}

/// The range and the number of entries that a store has to read for `search`.
fn read_of(search: &AccessLogSearch) -> (AccessLogRange, u32) {
    let range = search.cursor.map_or(search.range, |cursor| {
        search.range.ending_at(cursor.timestamp_nanos)
    });
    let limit = search
        .limit
        .saturating_add(skipped(search))
        .min(MAX_LOG_READ);
    (range, limit)
}

/// The page of `search` in the `entries` that [`read_of`] asked for.
fn page_of(search: &AccessLogSearch, mut entries: Vec<AccessLogEntry>) -> Vec<AccessLogEntry> {
    if let Some(cursor) = search.cursor {
        drop_returned(&mut entries, cursor.timestamp_nanos, skipped(search));
    }
    entries.truncate(usize::try_from(search.limit).unwrap_or(usize::MAX));
    entries
}

/// Removes the first `skip` entries at `timestamp_nanos`, which earlier pages returned.
fn drop_returned(entries: &mut Vec<AccessLogEntry>, timestamp_nanos: u64, skip: u32) {
    let mut left = skip;
    entries.retain(|entry| {
        let returned = left > 0 && entry.timestamp_nanos == timestamp_nanos;
        if returned {
            left = left.saturating_sub(1);
        }
        !returned
    });
}

/// Whether the store answered with a success status; a 504 is a query that took too long inside it.
const fn answered(response: &LokiResponse) -> Result<(), AccessLogQueryError> {
    match response.status {
        200..=299 => Ok(()),
        504 => Err(AccessLogQueryError::Timeout),
        _ => Err(AccessLogQueryError::Unavailable),
    }
}

#[async_trait::async_trait]
impl AccessLogQuery for LokiAccessLogQuery {
    async fn search(
        &self,
        search: &AccessLogSearch,
    ) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
        self.search_entries(search).await
    }

    async fn find(&self, id: Uuid) -> Result<Option<AccessLogEntry>, AccessLogQueryError> {
        self.find_entry(id).await
    }

    async fn ready(&self) -> Result<(), AccessLogQueryError> {
        self.probe().await
    }
}

#[cfg(test)]
mod tests;
