//! The GraphQL transport: `POST /api/graphql` and the development explorer (AD-18).

use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::CONTENT_SECURITY_POLICY;
use axum::response::{Html, IntoResponse as _, Response};
use axum::{Extension, Json};
use iam_application::Principal;
use serde_json::{Map, Value};
use shared_application::http::{ApiJson, Problem};

use crate::graphql::schema::ApiSchema;

/// Policy of the explorer page: the one third-party origin it loads from, and nothing else.
pub const EXPLORER_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src https://unpkg.com 'unsafe-inline'; style-src https://unpkg.com 'unsafe-inline'; img-src data:; font-src data:; connect-src 'self'; frame-ancestors 'none'";

const EXPLORER_PAGE: &str = include_str!("explorer.html");

/// Executes one GraphQL operation.
///
/// The body must be a JSON object with a string member `query`; operation errors are part of the
/// 200 response. The request data holds the `Option<Principal>` of the caller: `Some` when the
/// authentication middleware resolved a valid bearer token, `None` otherwise.
///
/// # Errors
///
/// The 422 problem when the body is not a GraphQL request. A body that is not JSON, has the wrong
/// media type or is too large is rejected by the extractor with its own problem.
pub async fn execute(
    State(schema): State<ApiSchema>,
    principal: Option<Extension<Principal>>,
    ApiJson(body): ApiJson<Map<String, Value>>,
) -> Result<Json<async_graphql::Response>, Problem> {
    let principal = principal.map(|Extension(principal)| principal);
    let request = graphql_request(body, principal).ok_or_else(|| {
        Problem::new(StatusCode::UNPROCESSABLE_ENTITY)
            .with_detail("The request body is not a GraphQL request.")
    })?;
    Ok(Json(execute_coded(&schema, request).await))
}

/// The `extensions.code` of a document that does not parse.
pub const CODE_PARSE_FAILED: &str = "GRAPHQL_PARSE_FAILED";
/// The `extensions.code` of a document that parses but is not valid for the schema.
pub const CODE_VALIDATION_FAILED: &str = "GRAPHQL_VALIDATION_FAILED";

/// Executes the request and gives every error of the request itself (a syntax error, an unknown
/// field, a depth or complexity limit) the `extensions.code` that async-graphql leaves out; the
/// errors of resolvers and extensions carry a path or their own code and stay as they are. The
/// HTTP status stays 200.
pub(crate) async fn execute_coded<E: async_graphql::Executor>(
    executor: &E,
    request: async_graphql::Request,
) -> async_graphql::Response {
    let query = request.query.clone();
    let mut response = executor.execute(request).await;
    let uncoded = |error: &async_graphql::ServerError| {
        error.path.is_empty()
            && error
                .extensions
                .as_ref()
                .is_none_or(|extensions| extensions.get("code").is_none())
    };
    if response.errors.iter().any(uncoded) {
        let code = if async_graphql::parser::parse_query(&query).is_err() {
            CODE_PARSE_FAILED
        } else {
            CODE_VALIDATION_FAILED
        };
        for error in response.errors.iter_mut().filter(|error| uncoded(error)) {
            error
                .extensions
                .get_or_insert_with(Default::default)
                .set("code", code);
        }
    }
    response
}

/// The request for a body that has a string member `query` and otherwise converts.
///
/// Its data holds the caller's principal.
#[must_use]
pub fn graphql_request(
    body: Map<String, Value>,
    principal: Option<Principal>,
) -> Option<async_graphql::Request> {
    to_request(body).map(|request| request.data(principal))
}

/// The request for a body that has a string member `query` and otherwise converts.
fn to_request(body: Map<String, Value>) -> Option<async_graphql::Request> {
    if !body.get("query").is_some_and(Value::is_string) {
        return None;
    }
    serde_json::from_value(Value::Object(body)).ok()
}

/// The development explorer page with its own content security policy.
pub async fn explorer() -> Response {
    (
        [(CONTENT_SECURITY_POLICY, EXPLORER_CONTENT_SECURITY_POLICY)],
        Html(EXPLORER_PAGE),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
