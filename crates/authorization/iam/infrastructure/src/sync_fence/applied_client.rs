//! `HyperAppliedPoller`: the `AppliedPoller` adapter over a plain hyper client (FR-76).
//!
//! It sends `GET /internal/policy/applied?atLeast=V&offset=O&wait=T` to the internal listener of a
//! gateway pod. A 200 answer means the pod enforces the version and carries the `hardBoundMs` of
//! the pod; any other answer (204 after the wait, 503 when the pod is busy), a connection failure
//! or an unusable body is unanswered. The application bounds the call in time.

use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use iam_domain::{AppliedPoller, AppliedRequest, GatewayPod, PodAnswer};
use serde::Deserialize;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

/// How long the connection to a pod may take.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);

/// The longest answer that is read; the report is a few hundred bytes.
const MAX_BODY: usize = 4096;

/// Long-polls the applied version of one gateway pod.
pub struct HyperAppliedPoller {
    client: Client<HttpConnector, Empty<Bytes>>,
}

impl std::fmt::Debug for HyperAppliedPoller {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HyperAppliedPoller")
            .finish_non_exhaustive()
    }
}

impl Default for HyperAppliedPoller {
    fn default() -> Self {
        Self::new()
    }
}

impl HyperAppliedPoller {
    /// A client that opens plain HTTP connections to the pods.
    #[must_use]
    pub fn new() -> Self {
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(CONNECT_TIMEOUT));
        connector.set_nodelay(true);
        Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
        }
    }

    async fn ask(&self, pod: &GatewayPod, request: AppliedRequest) -> PodAnswer {
        let unanswered = PodAnswer::Unanswered { hard_bound: None };
        let Some(request) = applied_uri(pod, request).and_then(|uri| {
            Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Empty::new())
                .ok()
        }) else {
            return unanswered;
        };
        let response = match self.client.request(request).await {
            Ok(response) => response,
            Err(error) => {
                log_unanswered(&error);
                return unanswered;
            }
        };
        if response.status() != StatusCode::OK {
            return unanswered;
        }
        match Limited::new(response.into_body(), MAX_BODY).collect().await {
            Ok(body) => parse(&body.to_bytes()),
            Err(error) => {
                log_unanswered(error.as_ref());
                unanswered
            }
        }
    }
}

fn log_unanswered(error: &(dyn std::error::Error + 'static)) {
    let failure = DependencyFailure::caused_by("policy.ask_applied", Dependency::Upstream, error)
        .or_kind(ErrorKind::Unavailable);
    log_failure!(
        WARN,
        failure,
        "a gateway pod did not say which policy it applied"
    );
}

/// `http://<address>:<port>/internal/policy/applied?atLeast=V&offset=O&wait=T`, with an IPv6
/// address in brackets; none for a pod without an address or an address that is no host.
fn applied_uri(pod: &GatewayPod, request: AppliedRequest) -> Option<Uri> {
    let address = pod.address()?;
    let host = if address.contains(':') {
        format!("[{address}]")
    } else {
        address.to_owned()
    };
    format!(
        "http://{host}:{}/internal/policy/applied?atLeast={}&offset={}&wait={}",
        pod.port(),
        request.at_least.value(),
        request.offset,
        request.wait.as_millis(),
    )
    .parse()
    .ok()
}

/// The part of the 200 answer that the fence reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    hard_bound_ms: Option<u64>,
}

/// The answer in `body` of a 200 response; a body that is no report leaves the pod unanswered,
/// because an answer that cannot be read proves nothing.
fn parse(body: &[u8]) -> PodAnswer {
    serde_json::from_slice::<Report>(body).map_or(
        PodAnswer::Unanswered { hard_bound: None },
        |report| PodAnswer::Applied {
            hard_bound: report.hard_bound_ms.map(Duration::from_millis),
        },
    )
}

#[async_trait::async_trait]
impl AppliedPoller for HyperAppliedPoller {
    async fn poll(&self, pod: &GatewayPod, request: AppliedRequest) -> PodAnswer {
        self.ask(pod, request).await
    }
}

#[cfg(test)]
mod tests;
