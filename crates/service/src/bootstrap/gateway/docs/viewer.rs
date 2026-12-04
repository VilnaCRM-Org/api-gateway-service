//! The viewer of the merged `OpenAPI` document on a docs host (ADR 0033, Story 2.6).
//!
//! On a docs host the gateway answers every path below `/api/docs` itself: the merged document at
//! `/api/docs/openapi.json`, the vendored `utoipa-swagger-ui` page at `/api/docs`, with its own
//! `Content-Security-Policy`, and the page's assets at `/api/docs/{*file}`, whose start-up script
//! loads `/api/docs/openapi.json`. An unknown asset is the 404 problem. The page and the assets are
//! those the IAM control plane serves for its own document (AD-19).

use axum::body::Body;
use axum::http::header::CONTENT_LENGTH;
use axum::http::{HeaderValue, Method};
use axum::response::Response;
use hyper::body::Body as _;
use iam_domain::NormalizedPath;

use crate::http::docs;

/// The segments of the path below which a docs host answers itself.
const PREFIX: [&str; 2] = ["api", "docs"];

/// The file name of the merged document below the prefix.
const DOCUMENT_FILE: &str = "openapi.json";

/// What a docs host answers itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocsPath {
    /// `/api/docs/openapi.json`: the merged document.
    Document,
    /// `/api/docs`: the viewer page.
    Page,
    /// `/api/docs/{*file}`: a file of the viewer, by its decoded path below `/api/docs/`.
    Asset(String),
}

impl DocsPath {
    /// What `path` names below `/api/docs`, or `None` for a path outside it.
    #[must_use]
    pub fn of(path: &NormalizedPath) -> Option<Self> {
        match path.segments() {
            [api, docs, rest @ ..] if [api.as_str(), docs.as_str()] == PREFIX => {
                Some(Self::below(rest))
            }
            _ => None,
        }
    }

    /// What the segments `rest` below the prefix name.
    fn below(rest: &[String]) -> Self {
        match rest {
            [] => Self::Page,
            [file] if file == DOCUMENT_FILE => Self::Document,
            _ => Self::Asset(rest.join("/")),
        }
    }
}

/// The viewer page for `method`, `GET` or `HEAD`.
#[must_use]
pub fn page(method: &Method) -> Response {
    for_method(docs::page(), method)
}

/// The viewer file `file` for `method`, `GET` or `HEAD`, or the 404 problem.
#[must_use]
pub fn asset(file: &str, method: &Method) -> Response {
    for_method(docs::asset(file), method)
}

/// `response` as it answers `method`: unchanged for `GET`, and with its length but without its
/// bytes for `HEAD`.
fn for_method(mut response: Response, method: &Method) -> Response {
    if method != Method::HEAD {
        return response;
    }
    if let Some(length) = response.body().size_hint().exact() {
        response
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from(length));
    }
    response.map(|_bytes| Body::empty())
}

#[cfg(test)]
mod tests;
