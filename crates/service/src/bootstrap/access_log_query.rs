//! The reading side of the audit lane: the hyper transport of the Loki queries and the wiring of
//! the adapter that reads access decisions (Story 14.3).
//!
//! The transport bounds each call (connection, answer and body) by `ACCESS_LOG_QUERY_TIMEOUT`: a
//! call that takes longer is a timeout, which the use case turns into 504 and never into a
//! partial page; a refused connection or a broken answer is unavailability, which becomes 503.

use std::sync::Arc;
use std::time::Duration;

use axum::http::header::{AUTHORIZATION, InvalidHeaderValue};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Uri};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use iam_domain::{AccessLogQuery, AccessLogQueryError};
use iam_infrastructure::{
    LokiAccessLogQuery, LokiQueryTransport, LokiResponse, VictoriaLogsAccessLogQuery,
};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::time::error::Elapsed;

use super::gateway::access_log::LOKI_APP_LABEL;
use crate::config::{AccessLogQuerySettings, AppEnv, DecisionSource, env_label};

/// The header that names the tenant of a query of Loki.
const TENANT_HEADER: HeaderName = HeaderName::from_static("x-scope-orgid");

/// The headers that name the tenant of a query of `VictoriaLogs`, which reads [`TENANT_HEADER`] only
/// from a push and answers a query without these two from the tenant `0:0`.
const ACCOUNT_HEADERS: [HeaderName; 2] = [
    HeaderName::from_static("accountid"),
    HeaderName::from_static("projectid"),
];

/// The longest answer that is read: a page of 500 decisions with the entries that a cursor skips
/// stays far below it.
const MAX_ANSWER: usize = 32 * 1_024 * 1_024;

/// Gets URLs from one Loki or `VictoriaLogs` for one tenant.
pub struct HyperLokiQueryTransport {
    client: Client<HttpConnector, Empty<Bytes>>,
    headers: HeaderMap,
    timeout: Duration,
}

impl std::fmt::Debug for HyperLokiQueryTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HyperLokiQueryTransport")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl HyperLokiQueryTransport {
    /// A transport for `tenant` whose calls take at most `timeout`.
    ///
    /// # Errors
    ///
    /// [`InvalidHeaderValue`] when `tenant` cannot be a header value.
    pub fn new(tenant: &str, timeout: Duration) -> Result<Self, InvalidHeaderValue> {
        let tenant = HeaderValue::from_str(tenant)?;
        Ok(Self::with_headers([(TENANT_HEADER, tenant)], timeout))
    }

    /// A transport for the `VictoriaLogs` tenant `tenant`, an account number with an optional
    /// project number such as `7:3`, whose calls take at most `timeout`.
    ///
    /// # Errors
    ///
    /// [`InvalidHeaderValue`] when a part of `tenant` cannot be a header value.
    pub fn for_account(tenant: &str, timeout: Duration) -> Result<Self, InvalidHeaderValue> {
        let (account, project) = tenant.split_once(':').unwrap_or((tenant, "0"));
        let [account_header, project_header] = ACCOUNT_HEADERS;
        let headers = [
            (account_header, HeaderValue::from_str(account)?),
            (project_header, HeaderValue::from_str(project)?),
        ];
        Ok(Self::with_headers(headers, timeout))
    }

    fn with_headers<const N: usize>(
        tenant: [(HeaderName, HeaderValue); N],
        timeout: Duration,
    ) -> Self {
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(timeout));
        connector.set_nodelay(true);
        Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            headers: HeaderMap::from_iter(tenant),
            timeout,
        }
    }

    /// The transport with `authorization` on every call, when there is one.
    #[must_use]
    pub fn with_login(mut self, authorization: Option<HeaderValue>) -> Self {
        self.headers
            .extend(authorization.map(|value| (AUTHORIZATION, value)));
        self
    }

    /// One GET of `url` and the read of its answer, without the time bound.
    async fn fetch(&self, url: &str) -> Result<LokiResponse, AccessLogQueryError> {
        let uri: Uri = url
            .parse()
            .map_err(|_error| AccessLogQueryError::Unavailable)?;
        let mut request = Request::new(Empty::<Bytes>::new());
        *request.method_mut() = Method::GET;
        *request.uri_mut() = uri;
        *request.headers_mut() = self.headers.clone();
        let response = self
            .client
            .request(request)
            .await
            .map_err(|error| unavailable(&error))?;
        let status = response.status().as_u16();
        let body = Limited::new(response.into_body(), MAX_ANSWER)
            .collect()
            .await
            .map_err(|error| unavailable(error.as_ref()))?
            .to_bytes();
        Ok(LokiResponse {
            status,
            body: body.to_vec(),
        })
    }
}

#[async_trait::async_trait]
impl LokiQueryTransport for HyperLokiQueryTransport {
    async fn get(&self, url: &str) -> Result<LokiResponse, AccessLogQueryError> {
        tokio::time::timeout(self.timeout, self.fetch(url))
            .await
            .unwrap_or_else(|elapsed| Err(late(&elapsed, self.timeout)))
    }
}

/// The operation of a query in the log. The query is not logged: it may name a person.
const QUERY: &str = "access_log.query";

fn unavailable(error: &(dyn std::error::Error + 'static)) -> AccessLogQueryError {
    let failure = DependencyFailure::caused_by(QUERY, Dependency::LogStore, error)
        .or_kind(ErrorKind::Unavailable);
    log_failure!(WARN, failure, "the access log store did not answer");
    AccessLogQueryError::Unavailable
}

fn late(elapsed: &Elapsed, limit: Duration) -> AccessLogQueryError {
    let failure = DependencyFailure::caused_by(QUERY, Dependency::LogStore, elapsed)
        .or_kind(ErrorKind::Timeout)
        .after(limit);
    log_failure!(WARN, failure, "the access log store did not answer");
    AccessLogQueryError::Timeout
}

/// The name of the container of the gateway in the chart; the log collector labels its lines with it.
const GATEWAY_CONTAINER: &str = "iam-gateway";

/// The adapter that reads access decisions from the store of `settings`: from Loki the entries that
/// the gateways of `app_env` labelled, from `VictoriaLogs` the lines of the gateway.
///
/// Nothing here touches the network; the first connection is made by the first query.
///
/// # Errors
///
/// [`InvalidHeaderValue`] when the tenant cannot be a header value.
pub fn access_log_query(
    settings: &AccessLogQuerySettings,
    app_env: AppEnv,
) -> Result<Arc<dyn AccessLogQuery>, InvalidHeaderValue> {
    let tenant = settings.tenant_id.as_str();
    let base = settings.query_url.to_string();
    let login = settings.authorization.clone();
    Ok(match &settings.source {
        DecisionSource::Loki => {
            let transport = HyperLokiQueryTransport::new(tenant, settings.timeout)?;
            Arc::new(LokiAccessLogQuery::new(
                Arc::new(transport.with_login(login)),
                &base,
                LOKI_APP_LABEL,
                env_label(app_env),
            ))
        }
        DecisionSource::VictoriaLogs { namespace } => {
            let transport = HyperLokiQueryTransport::for_account(tenant, settings.timeout)?;
            Arc::new(VictoriaLogsAccessLogQuery::new(
                Arc::new(transport.with_login(login)),
                &base,
                namespace,
                GATEWAY_CONTAINER,
            ))
        }
    })
}

#[cfg(test)]
mod tests;
