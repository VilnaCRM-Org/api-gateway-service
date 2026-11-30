//! Opens the record of the write mode of a request (FR-75).
//!
//! The extractors of `Prefer: wait=` and the GraphQL `consistency` input record the mode they read,
//! and the unit of work that commits the write reads it back
//! ([`iam_application::write_mode_request`]); this middleware opens the record around every
//! request, so a mode never leaks from one request to the next.

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;

/// Runs the rest of the stack inside a fresh record of the requested write mode.
pub async fn scope_write_mode(request: Request, next: Next) -> Response {
    iam_application::write_mode_request::scoped(next.run(request)).await
}

#[cfg(test)]
mod tests;
