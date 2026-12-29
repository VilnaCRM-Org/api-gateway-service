//! Request id sanitising (AD-13).
//!
//! An inbound `x-request-id` is kept only when it is a UUID in its usual form of 36 characters;
//! otherwise it is dropped, and the request-id layers behind this middleware generate one. The id is
//! in every log line of the request, so a client must not be able to write a text of its own there.

use axum::extract::Request;
use axum::http::HeaderName;
use axum::middleware::Next;
use axum::response::Response;
use shared_domain::Uuid;

/// Name of the request id header.
pub const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// The length of `01234567-89ab-cdef-0123-456789abcdef`; the parser takes other forms as well.
const LENGTH: usize = 36;

fn is_acceptable(value: &[u8]) -> bool {
    value.len() == LENGTH && std::str::from_utf8(value).is_ok_and(|text| Uuid::parse(text).is_ok())
}

/// Drops an inbound request id that is no UUID.
///
/// A request without the header, or with an acceptable value, passes unchanged.
pub async fn sanitize_request_id(mut request: Request, next: Next) -> Response {
    let acceptable = request
        .headers()
        .get(&REQUEST_ID_HEADER)
        .is_none_or(|value| is_acceptable(value.as_bytes()));
    if !acceptable {
        request.headers_mut().remove(&REQUEST_ID_HEADER);
    }
    next.run(request).await
}

#[cfg(test)]
mod tests;
