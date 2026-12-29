//! W3C trace context: the trace that the caller of a request belongs to.
//!
//! The header goes on to the upstream unchanged, so a line here and a line there have the same
//! `trace_id`. A request without a valid header has none; its `x-request-id` joins the lines then.

use axum::http::{HeaderMap, HeaderName};

/// Header that carries the W3C trace context.
pub const TRACEPARENT: HeaderName = HeaderName::from_static("traceparent");

/// The trace id of `<2 hex>-<32 hex>-<16 hex>-<2 hex>`, or `None` when the header is absent,
/// malformed, of the forbidden version `ff` or carries an all-zero id.
#[must_use]
pub fn inbound_trace_id(headers: &HeaderMap) -> Option<&str> {
    let header = headers.get(TRACEPARENT)?.to_str().ok()?;
    let mut parts = header.split('-');
    let (version, trace_id, parent, flags) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let valid = parts.next().is_none()
        && is_hex(version, 2)
        && version != "ff"
        && is_hex(trace_id, 32)
        && !is_zero(trace_id)
        && is_hex(parent, 16)
        && !is_zero(parent)
        && is_hex(flags, 2);
    valid.then_some(trace_id)
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_zero(text: &str) -> bool {
    text.bytes().all(|byte| byte == b'0')
}

#[cfg(test)]
mod tests;
