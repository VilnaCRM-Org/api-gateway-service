//! The headers of a request that bypasses the router and of the answer it gets (security audit of
//! Stories 8.5 and 8.6 of issue #27): the bypass forwards nothing that the router path would not.
//!
//! The router sends a subgraph only the request headers its configuration names
//! (`headers.all.request` of `deploy/federation-router/router.config.yaml` and of the Kubernetes
//! `ConfigMap` that carries the same file), so a bypassed request keeps only those, [`PROPAGATED`],
//! and what an HTTP request of a GraphQL body needs, [`TRANSPORT`]: never a cookie, the
//! `__Host-auth_token` cookie included, nor any other client header. `Authorization` is among the
//! propagated headers, but the header rewrite has already removed it unless the target forwards
//! credentials. The forwarder replaces `Accept-Encoding` with `identity`, and the pipeline sets
//! `Content-Length` to the length of the forwarded body.
//!
//! The router answers a client with its own headers, never with those of a subgraph, so a bypassed
//! answer keeps only the headers that describe its body, [`ANSWERED`]: `Set-Cookie` and every
//! other header of the subgraph are dropped, before the edge compression adds its own
//! `Content-Encoding`. The status of the subgraph is kept. Every answer of the router varies on
//! `Accept-Encoding`, compressed by the edge or not, so a bypassed answer carries
//! `Vary: accept-encoding` too, also below the compression threshold, and a cache keeps the two
//! paths apart in the same way.

use axum::http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, VARY};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::Response;

/// The request headers the router propagates to every subgraph; a unit test holds this list equal
/// to the router configuration.
pub(in super::super) const PROPAGATED: [&str; 6] = [
    "authorization",
    "x-request-id",
    "x-iam-subject",
    "x-iam-subject-kind",
    "x-iam-session",
    "x-iam-policy-version",
];

/// The request headers that any HTTP request of a GraphQL body needs besides.
pub(in super::super) const TRANSPORT: [&str; 4] = [
    "content-type",
    "accept",
    "content-length",
    "accept-encoding",
];

/// The response headers of the subgraph that reach the client: those that describe the body.
const ANSWERED: [HeaderName; 3] = [CONTENT_TYPE, CONTENT_ENCODING, CONTENT_LENGTH];

/// Removes every request header that is neither propagated by the router nor needed to transport
/// the body.
pub(in super::super) fn restrict_request(headers: &mut HeaderMap) {
    retain(headers, |name| {
        PROPAGATED.contains(&name.as_str()) || TRANSPORT.contains(&name.as_str())
    });
}

/// The answer of the subgraph with only the headers that describe its body, its status and the
/// `Vary: accept-encoding` of every router answer.
pub(in super::super) fn restrict_response(mut response: Response) -> Response {
    let headers = response.headers_mut();
    retain(headers, |name| ANSWERED.contains(name));
    headers.insert(VARY, HeaderValue::from_name(ACCEPT_ENCODING));
    response
}

/// Removes every header whose name `keep` refuses, with all its values.
fn retain(headers: &mut HeaderMap, keep: impl Fn(&HeaderName) -> bool) {
    let dropped: Vec<HeaderName> = headers.keys().filter(|name| !keep(name)).cloned().collect();
    for name in dropped {
        headers.remove(name);
    }
}

#[cfg(test)]
mod tests;
