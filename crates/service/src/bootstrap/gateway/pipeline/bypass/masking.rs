//! The error messages of a bypassed answer, masked as the router masks them (F8 of the security
//! audit of Stories 8.5 and 8.6 of issue #27, found by the equivalence test of Story 8.7).
//!
//! Hive Router replaces the message of every subgraph error with `Unexpected error` and names the
//! subgraph in `extensions.service`, so an error text that a subgraph writes for its own logs never
//! reaches a client. A bypassed answer gets the same treatment: every `errors[].message` becomes
//! [`MASKED_MESSAGE`], `extensions.service` names the subgraph, and `path`, `locations`, the other
//! members of `extensions` (`code` first among them) and `data` are kept.
//!
//! The answer is read whole, up to [`RESPONSE_LIMIT`] (32 MiB, the bound NFR-11 puts on a merged
//! document, and independent of the request body limit of the route, which is 64 KiB by default
//! and would refuse an ordinary answer), before the edge compression. A
//! body that holds neither the key `"errors"` nor a `\u` escape (with which a key could spell
//! `errors` otherwise) has no error to mask and is relayed as it came, without being parsed; any
//! other body is parsed, and re-written only when it has an `errors` member.
//!
//! The masking fails safe: an answer it cannot inspect is never relayed, because it may carry the
//! very text the router would hide. A body that is not `application/json` or
//! `application/graphql-response+json`, that carries a `Content-Encoding` (the subgraph was asked
//! for `identity`), that is longer than [`RESPONSE_LIMIT`] or that fails to read, and a body that may hold
//! errors but is not a GraphQL response object, are answered 502 like an upstream that failed.

use axum::body::{Body, Bytes, to_bytes};
use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use iam_domain::{ForwardError, ServiceName};
use serde::de::Error as _;
use serde_json::{Map, Value};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

/// The message every subgraph error carries after masking, the router's.
pub(in super::super) const MASKED_MESSAGE: &str = "Unexpected error";

/// The media types of a GraphQL response the masking can read.
const JSON_TYPES: [&str; 2] = ["application/json", "application/graphql-response+json"];

/// The longest answer of a subgraph the masking reads: 32 MiB, as the bound of a merged document
/// (NFR-11). It bounds a response, so it does not follow the request body limit of the route.
pub(in super::super) const RESPONSE_LIMIT: usize = 32 * 1024 * 1024;

/// What the masking of one bypassed answer needs: the subgraph it came from and the longest answer
/// it reads.
#[derive(Debug, Clone)]
pub(in super::super) struct Masking {
    pub(in super::super) subgraph: ServiceName,
    pub(in super::super) limit: usize,
}

impl Masking {
    /// The masking of the answers of `subgraph`, bounded by [`RESPONSE_LIMIT`].
    pub(in super::super) const fn new(subgraph: ServiceName) -> Self {
        Self {
            subgraph,
            limit: RESPONSE_LIMIT,
        }
    }
}

/// The answer of the subgraph with its error messages masked, or [`ForwardError::Upstream`] (502)
/// when the answer cannot be inspected.
///
/// # Errors
///
/// [`ForwardError::Upstream`] for a body that is not JSON, is encoded, is above [`RESPONSE_LIMIT`], fails
/// to read or may hold errors without being a GraphQL response object.
pub(in super::super) async fn mask(
    masking: &Masking,
    response: Response,
) -> Result<Response, ForwardError> {
    let (mut parts, body) = response.into_parts();
    if !readable(&parts.headers) {
        return Err(unmasked(
            masking,
            &serde_json::Error::custom("the answer is not plain JSON"),
        ));
    }
    let bytes = to_bytes(body, masking.limit)
        .await
        .map_err(|error| unmasked(masking, &error))?;
    let bytes =
        masked(bytes, masking.subgraph.as_str()).map_err(|error| unmasked(masking, &error))?;
    parts
        .headers
        .insert(CONTENT_LENGTH, HeaderValue::from(bytes.len()));
    Ok(Response::from_parts(parts, Body::from(bytes)))
}

/// The answer 502 for a body that the masking cannot read, with the reason in the log. The body
/// itself is never logged.
fn unmasked(masking: &Masking, error: &(dyn std::error::Error + 'static)) -> ForwardError {
    let failure = DependencyFailure::caused_by("subgraph.mask", Dependency::Upstream, error)
        .or_kind(ErrorKind::InvalidData);
    log_failure!(WARN, failure, "the answer of a subgraph cannot be inspected"; subgraph = masking.subgraph.as_str());
    ForwardError::Upstream
}

/// Whether the body is a plain JSON body that the masking can read.
fn readable(headers: &HeaderMap) -> bool {
    let json = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| {
            JSON_TYPES
                .iter()
                .any(|known| media.trim().eq_ignore_ascii_case(known))
        });
    json && !headers.contains_key(CONTENT_ENCODING)
}

/// The body with its error messages masked: `bytes` itself when it has no `errors` member.
///
/// # Errors
///
/// The reason, for a body that may hold errors but is not a GraphQL response object whose `errors` is a list of objects with object `extensions`.
fn masked(bytes: Bytes, subgraph: &str) -> serde_json::Result<Bytes> {
    if !may_hold_errors(&bytes) {
        return Ok(bytes);
    }
    let mut document: Value = serde_json::from_slice(&bytes)?;
    let object = document
        .as_object_mut()
        .ok_or_else(|| serde_json::Error::custom("the answer is no object"))?;
    let Some(errors) = object.get_mut("errors") else {
        return Ok(bytes);
    };
    let errors = errors
        .as_array_mut()
        .ok_or_else(|| serde_json::Error::custom("`errors` is no list"))?;
    for error in errors {
        mask_error(error, subgraph)?;
    }
    Ok(Bytes::from(document.to_string()))
}

/// Whether the body may name an `errors` member: it holds the key as written, or a `\u` escape
/// that could spell it.
fn may_hold_errors(bytes: &[u8]) -> bool {
    contains(bytes, b"\"errors\"") || contains(bytes, b"\\u")
}

/// Whether `needle` occurs in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Masks one error: the router's message, and the subgraph in `extensions.service`.
///
/// # Errors
///
/// The reason, for an error that is not an object, or whose `extensions` is not
/// an object.
fn mask_error(error: &mut Value, subgraph: &str) -> serde_json::Result<()> {
    let error = error
        .as_object_mut()
        .ok_or_else(|| serde_json::Error::custom("an error is no object"))?;
    error.insert("message".to_owned(), Value::from(MASKED_MESSAGE));
    let extensions = error
        .entry("extensions")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| serde_json::Error::custom("`extensions` is no object"))?;
    extensions.insert("service".to_owned(), Value::from(subgraph));
    Ok(())
}

#[cfg(test)]
mod tests;
