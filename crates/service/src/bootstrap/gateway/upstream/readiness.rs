//! The readiness request of the router sidecar (Story 5.7 of issue #27).
//!
//! The gateway asks the router of `GATEWAY_ROUTER_URL` for `GET <GATEWAY_ROUTER_READY_PATH>` over
//! a pooled keep-alive HTTP/1.1 client of its own, always HTTP/1.1 whatever `GATEWAY_ROUTER_PROTOCOL`
//! says and separate from the pool of the requests of federated routes (its own connect timeout, no
//! idle limit), so a check reuses an open loopback connection instead of opening one per probe. The caller bounds
//! the whole check with its own timeout.

use axum::http::uri::PathAndQuery;
use axum::http::{Method, Uri};
use http_body_util::{BodyExt as _, Limited};
use hyper_util::client::legacy::Error;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

use super::payload::Payload;
use super::{ClientKey, HyperUpstreamForwarder, UNLIMITED_IDLE, absolute, authority_of};

/// The connect timeout of a readiness request, in milliseconds: the router is on the loopback, so
/// a connection that is not open by then will not open in time for the check.
const READINESS_CONNECT_MS: u32 = 500;

/// The most bytes of the router's readiness body that are read, so that the connection goes back
/// to the pool; a longer body is cut off and the status alone decides.
const READINESS_BODY_LIMIT: usize = 4096;

/// Whether the router of `forwarder` answers `GET path` with a 2xx status. `false` without a
/// router, when the request cannot be sent or when any other status comes back.
pub(super) async fn router_ready(forwarder: &HyperUpstreamForwarder, path: &PathAndQuery) -> bool {
    let Some(uri) = readiness_uri(forwarder, path) else {
        return false;
    };
    let mut request = axum::http::Request::new(Payload::Empty.body());
    *request.method_mut() = Method::GET;
    *request.uri_mut() = uri;
    let client = forwarder.pooled(ClientKey {
        http2: false,
        connect_ms: READINESS_CONNECT_MS,
        idle: UNLIMITED_IDLE,
    });
    let response = match client.request(request).await {
        Ok(response) => response,
        Err(error) => return unanswered(&error),
    };
    let ready = response.status().is_success();
    drop(
        Limited::new(response.into_body(), READINESS_BODY_LIMIT)
            .collect()
            .await,
    );
    ready
}

fn unanswered(error: &Error) -> bool {
    let failure = DependencyFailure::caused_by("router.ready", Dependency::Upstream, error)
        .or_kind(ErrorKind::Unavailable);
    log_failure!(WARN, failure, "the federation router is not ready");
    false
}

/// The absolute URI of `path` on the router of `forwarder`; `None` without a router.
fn readiness_uri(forwarder: &HyperUpstreamForwarder, path: &PathAndQuery) -> Option<Uri> {
    let authority = forwarder.router.as_ref().and_then(authority_of)?;
    absolute(&authority, &Uri::from(path.clone()))
}

#[cfg(test)]
mod tests;
