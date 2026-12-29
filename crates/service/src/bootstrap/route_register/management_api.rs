//! The requests that the route Job sends to the management API.
//!
//! The token is read again for every request, because Kubernetes rotates it, and is in no error.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, ETAG, IF_MATCH};
use axum::http::request::Builder;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use iam_application::http::extract::PREFER;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use shared_domain::BoxError;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

use super::{Patience, RegisterError};
use crate::config::RouteRegisterSettings;

/// The field `operation` of a failure of the registration.
pub const OPERATION: &str = "routes.register";

/// The characters of a refusal that the log of the Job gets.
const MAX_REASON: usize = 1_000;

/// The largest answer that is read; a request with a route set holds at most 6 MiB.
const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// Why an attempt ended without an outcome.
#[derive(Debug)]
pub(super) enum Stop {
    /// The API was not reached or answered 5xx, for this reason; another attempt may help.
    Again(String),
    /// Another attempt would end the same way.
    Final(RegisterError),
}

/// An entry of a list, as far as the routes need it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entry {
    pub(super) id: String,
    pub(super) name: String,
    /// The service of an upstream; a rate policy has none.
    pub(super) catalog_service: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    items: Vec<Entry>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Set {
    routes: Vec<Value>,
}

/// The routes of a host and their version.
pub(super) struct RouteSet {
    pub(super) routes: Vec<Value>,
    pub(super) etag: HeaderValue,
}

/// What a problem document says.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Refusal {
    detail: Option<String>,
    violations: Vec<Violation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Violation {
    property_path: String,
    message: String,
}

/// An answer below 500.
pub(super) struct Answer {
    request: String,
    pub(super) status: StatusCode,
    pub(super) headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    /// The answer when it is a success.
    pub(super) fn accepted(self) -> Result<Self, Stop> {
        if self.status.is_success() {
            return Ok(self);
        }
        Err(Stop::Final(RegisterError::Refused {
            reason: reason(&self.body),
            status: self.status,
            request: self.request,
        }))
    }

    fn parsed<T: DeserializeOwned>(&self) -> Result<T, Stop> {
        serde_json::from_slice(&self.body).map_err(|_error| self.unknown())
    }

    fn unknown(&self) -> Stop {
        Stop::Final(RegisterError::UnknownAnswer(self.request.clone()))
    }
}

/// The text of a problem document on one line of at most [`MAX_REASON`] characters. The answer may
/// come from anything behind the address, so only printable ASCII reaches the log.
fn reason(body: &[u8]) -> String {
    let refusal: Refusal = serde_json::from_slice(body).unwrap_or_default();
    let violations = refusal
        .violations
        .iter()
        .map(|violation| format!("{}: {}", violation.property_path, violation.message));
    let lines: Vec<String> = refusal.detail.into_iter().chain(violations).collect();
    if lines.is_empty() {
        return "no reason given".to_owned();
    }
    lines
        .join("; ")
        .chars()
        .take(MAX_REASON)
        .map(|letter| {
            if letter.is_ascii_graphic() {
                letter
            } else {
                ' '
            }
        })
        .collect()
}

/// The management API as the service of the token sees it.
pub(super) struct ManagementApi {
    client: Client<HttpConnector, Full<Bytes>>,
    base: String,
    token_file: PathBuf,
    patience: Patience,
}

impl ManagementApi {
    pub(super) fn new(settings: &RouteRegisterSettings, patience: Patience) -> Self {
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(patience.read));
        connector.set_nodelay(true);
        Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            base: settings
                .gateway_url
                .to_string()
                .trim_end_matches('/')
                .to_owned(),
            token_file: settings.token_file.clone(),
            patience,
        }
    }

    /// Every entry of the list at `path`, over all its pages.
    pub(super) async fn entries(&self, path: &str) -> Result<Vec<Entry>, Stop> {
        let mut entries = Vec::new();
        let mut query = "?limit=100".to_owned();
        loop {
            let page: Page = self.get(path, &query).await?.parsed()?;
            entries.extend(page.items);
            let Some(cursor) = page.next_cursor else {
                return Ok(entries);
            };
            let cursor = utf8_percent_encode(&cursor, NON_ALPHANUMERIC);
            query = format!("?limit=100&after={cursor}");
        }
    }

    /// The route set at `path` with its version.
    pub(super) async fn route_set(&self, path: &str) -> Result<RouteSet, Stop> {
        let answer = self.get(path, "").await?;
        let set: Set = answer.parsed()?;
        let etag = answer.headers.get(ETAG).ok_or_else(|| answer.unknown())?;
        Ok(RouteSet {
            routes: set.routes,
            etag: etag.clone(),
        })
    }

    /// Replaces the route set of the version `etag` and waits until every gateway pod serves it.
    pub(super) async fn replace(
        &self,
        path: &str,
        etag: HeaderValue,
        body: String,
    ) -> Result<Answer, Stop> {
        let request = self
            .request(Method::PUT, path)
            .header(CONTENT_TYPE, "application/json")
            .header(PREFER, "wait=propagated")
            .header(IF_MATCH, etag);
        let name = format!("PUT {path}");
        self.send(name, request, body, self.patience.write).await
    }

    async fn get(&self, path: &str, query: &str) -> Result<Answer, Stop> {
        let request = self.request(Method::GET, &format!("{path}{query}"));
        let name = format!("GET {path}");
        self.send(name, request, String::new(), self.patience.read)
            .await?
            .accepted()
    }

    fn request(&self, method: Method, target: &str) -> Builder {
        let uri = format!("{}{target}", self.base);
        Request::builder().method(method).uri(uri)
    }

    /// Sends the request with the token of this moment.
    async fn send(
        &self,
        name: String,
        request: Builder,
        body: String,
        limit: Duration,
    ) -> Result<Answer, Stop> {
        let token = self
            .authorization()
            .map_err(|error| Stop::Final(RegisterError::Token(error)))?;
        let request = request.header(AUTHORIZATION, token);
        let (status, headers, body) = tokio::time::timeout(limit, self.exchange(request, body))
            .await
            .map_err(|elapsed| {
                log_attempt(&failure(&elapsed).after(limit));
                Stop::Again(format!("{name} got no answer in time"))
            })?
            .map_err(|error| {
                log_attempt(&failure(error.as_ref()));
                Stop::Again(format!("{name} failed: {error}"))
            })?;
        if status.is_server_error() {
            log_attempt(
                &DependencyFailure::of_kind(
                    OPERATION,
                    Dependency::Upstream,
                    ErrorKind::Unavailable,
                )
                .with_code(status.as_str()),
            );
            return Err(Stop::Again(format!("{name} was answered with {status}")));
        }
        Ok(Answer {
            request: name,
            status,
            headers,
            body,
        })
    }

    async fn exchange(
        &self,
        request: Builder,
        body: String,
    ) -> Result<(StatusCode, HeaderMap, Bytes), BoxError> {
        let request = request.body(Full::from(body))?;
        let (parts, body) = self.client.request(request).await?.into_parts();
        let body = Limited::new(body, MAX_ANSWER).collect().await?.to_bytes();
        Ok((parts.status, parts.headers, body))
    }

    /// The header with the token of the file.
    fn authorization(&self) -> io::Result<HeaderValue> {
        let token = std::fs::read_to_string(&self.token_file)?;
        let mut header = HeaderValue::from_str(&format!("Bearer {}", token.trim()))
            .map_err(|_error| io::Error::other("the file holds no token"))?;
        header.set_sensitive(true);
        Ok(header)
    }
}

fn failure(error: &(dyn std::error::Error + 'static)) -> DependencyFailure {
    DependencyFailure::caused_by(OPERATION, Dependency::Upstream, error)
}

/// The entry of a request that is sent again, so that the log names the cause of every attempt and
/// not only the last one.
fn log_attempt(failure: &DependencyFailure) {
    log_failure!(
        WARN,
        failure,
        "the management API gave no answer; the request is sent again"
    );
}

#[cfg(test)]
mod tests;
