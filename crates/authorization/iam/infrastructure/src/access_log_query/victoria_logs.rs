//! The adapter that reads access decisions back from `VictoriaLogs` (Story 16.4, ADR 0038).
//!
//! The gateways push to the Loki-compatible endpoint of `VictoriaLogs`, which takes the JSON line of
//! a decision apart into fields of its own. This adapter asks for those fields in `LogsQL` and
//! puts the record together again, so a search returns the same entries and pages as one of Loki.

use std::sync::Arc;

use iam_domain::{
    AccessLogEntry, AccessLogQuery, AccessLogQueryError, AccessLogRange, AccessLogSearch,
};
use shared_domain::Uuid;

use self::fields::entries_of;
use self::logsql::{find_query, query_url, ready_url, search_query};
use super::logql::Labels;
use super::{LokiQueryTransport, answered, page_of, read_of};

mod fields;
mod logsql;

/// Reads the decisions of the audit lane from `VictoriaLogs`.
#[derive(Debug)]
pub struct VictoriaLogsAccessLogQuery {
    transport: Arc<dyn LokiQueryTransport>,
    base: String,
    labels: Labels,
}

impl VictoriaLogsAccessLogQuery {
    /// An adapter that queries the `VictoriaLogs` at `base` (a URL such as
    /// `http://victoria-logs:9428`) for the entries labelled `app` and `env`, through `transport`.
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

    /// The entries that `query` finds in `range`, newest first.
    async fn query(
        &self,
        query: &str,
        range: AccessLogRange,
    ) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
        let response = self
            .transport
            .get(&query_url(&self.base, query, range))
            .await?;
        answered(&response)?;
        entries_of(&response.body)
    }

    async fn search_entries(
        &self,
        search: &AccessLogSearch,
    ) -> Result<Vec<AccessLogEntry>, AccessLogQueryError> {
        let (range, limit) = read_of(search);
        let query = search_query(&self.labels, &search.filter, limit);
        let entries = self.query(&query, range).await?;
        Ok(page_of(search, entries))
    }

    async fn find_entry(&self, id: Uuid) -> Result<Option<AccessLogEntry>, AccessLogQueryError> {
        let Some(range) = AccessLogRange::around(id) else {
            return Ok(None);
        };
        let entries = self.query(&find_query(&self.labels, id), range).await?;
        Ok(entries
            .into_iter()
            .find(|entry| entry.record.decision_id == id))
    }

    async fn probe(&self) -> Result<(), AccessLogQueryError> {
        let response = self.transport.get(&ready_url(&self.base)).await?;
        answered(&response)
    }
}

#[async_trait::async_trait]
impl AccessLogQuery for VictoriaLogsAccessLogQuery {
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
