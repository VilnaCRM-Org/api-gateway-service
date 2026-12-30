//! The name of a request method in a log line, an access record or a metric label.

use axum::http::Method;

/// The name of every method outside the HTTP standard.
const OTHER: &str = "_OTHER";

/// The name of `method`, or `_OTHER` for one outside the HTTP standard: a client may send any word
/// as a method, so the word itself reaches no log and creates no metric series.
#[must_use]
pub fn method_name(method: &Method) -> &'static str {
    [
        "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "CONNECT", "TRACE",
    ]
    .into_iter()
    .find(|known| *known == method.as_str())
    .unwrap_or(OTHER)
}

#[cfg(test)]
mod tests;
