//! The GraphQL routes of the pipeline (Story 10.8, FR-8, FR-60).
//!
//! A route flagged `graphql` accepts `POST` only, so an operation never travels in a URL, and a
//! body of `application/json` only. The pipeline buffers the body up to the limit of the route,
//! decodes the envelope, has the [`RequestAuthorizer`](iam_application::RequestAuthorizer)
//! authorize every coordinate that the documents select, and forwards the original bytes: the
//! upstream reads exactly what was authorized.
//!
//! The envelope accepts the members `query`, `operationName`, `variables` and `extensions` and no
//! other, a `query` that is a non-empty string, and no `extensions.persistedQuery`, so no operation
//! reaches an upstream without a document that the gateway authorized. A top-level member given
//! twice is refused, because two parsers could read the two values differently. A JSON array is a
//! batch of at most [`MAX_BATCH_OPERATIONS`] operations.

use std::sync::Arc;
use std::time::Duration;

use super::access::Observed;
use super::{Identified, Matched, Pipeline, Refusal, permitted, route_of};
use axum::body::{Body, Bytes};
use axum::http::header::{ALLOW, CONTENT_TYPE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use iam_application::{
    Authorization, GraphQlAuthorization, GraphQlOperation, MAX_BATCH_OPERATIONS, Principal,
    TracedAuthorization,
};
use iam_domain::{
    DecisionReason, ForwardError, HttpMethod, NormalizedPath, PolicySnapshot, RouteState,
};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use shared_application::http::Problem;

/// The `type` of the 400 problem of a body that is not a GraphQL request the gateway accepts.
pub(super) const TYPE_MALFORMED_GRAPHQL_REQUEST: &str = "/problems/malformed_graphql_request";

/// The members of the envelope.
const MEMBERS: [&str; 4] = ["query", "operationName", "variables", "extensions"];

/// How long a subject over its parse budget is told to wait, in seconds.
const BUDGET_RETRY_SECONDS: u64 = 1;

/// Steps 5 to 7 for a GraphQL route: authentication, the policies that count by subject, the
/// body, and the authorization of every coordinate the documents select. The body that comes
/// back holds the bytes the client sent.
pub(super) async fn identify(
    pipeline: &Pipeline,
    matched: &Matched<'_>,
    body: Body,
    seen: &mut Observed,
) -> Result<Identified, Refusal> {
    let Matched {
        parts,
        route,
        request,
    } = *matched;
    let principal = pipeline.authenticate(request.snapshot, parts, seen).await?;
    super::cors::csrf(parts, request.method, route)?;
    super::rate_limit::subject(
        pipeline.rate_limits.as_ref(),
        parts,
        request.snapshot,
        route,
        &principal,
    )
    .await?;
    let (body, operation) = authorize(pipeline, matched, &principal, body, seen).await?;
    Ok(Identified {
        principal: Some(principal),
        body,
        operation,
    })
}

async fn authorize(
    pipeline: &Pipeline,
    matched: &Matched<'_>,
    principal: &Principal,
    body: Body,
    seen: &mut Observed,
) -> Result<(Body, Option<Arc<GraphQlOperation>>), Refusal> {
    no_federated_stream(matched.route)?;
    content_type(&matched.parts.headers)?;
    let bytes = buffer(
        body,
        matched.route.fields.body_limit().bytes(),
        body_read_timeout(matched.route),
    )
    .await?;
    let operations = decode(&bytes)?;
    one_operation_per_stream(matched.route.fields.flags().streaming(), operations.len())?;
    let decided = decide(pipeline, matched, principal, &operations).await;
    match decided {
        GraphQlAuthorization::RateLimited => Err(Refusal::RateLimited(BUDGET_RETRY_SECONDS)),
        GraphQlAuthorization::Decided(traced) => {
            admit(traced, seen)?;
            let operation = streamed(matched.route, operations);
            Ok((Body::from(bytes), operation))
        }
    }
}

/// The decision on `operations`: against the supergraph of the snapshot on a federated route
/// (Story 5.4 of issue #27), against the catalogue of the route's service on any other.
async fn decide(
    pipeline: &Pipeline,
    matched: &Matched<'_>,
    principal: &Principal,
    operations: &[GraphQlOperation],
) -> GraphQlAuthorization {
    if matched.route.fields.flags().federated() {
        return pipeline
            .federated
            .authorize(matched.request, principal, operations)
            .await;
    }
    pipeline
        .authorizer
        .authorize_graphql(matched.request, principal, operations)
        .await
}

/// A federated route opens no stream: its requests are forwarded to the router as they are, and
/// no open federated operation is decided again after a revocation, so a route that is also
/// flagged `streaming` is refused 403 `unknown_operation` before its body is read.
const fn no_federated_stream(route: &RouteState) -> Result<(), Refusal> {
    let flags = route.fields.flags();
    if flags.federated() && flags.streaming() {
        return Err(Refusal::Forbidden(DecisionReason::UnknownOperation));
    }
    Ok(())
}

/// A request on a route flagged `streaming` opens a stream, and the stream is decided again with
/// the one operation that authorized it, so a batch (or an empty array) is refused 400 there: no
/// stream is served without the operation that authorized it in its grant.
const fn one_operation_per_stream(streaming: bool, operations: usize) -> Result<(), Refusal> {
    if streaming && operations != 1 {
        return Err(Refusal::BadRequest(
            "A streaming GraphQL route takes exactly one operation per request.",
        ));
    }
    Ok(())
}

/// The operation a request on a route flagged `streaming` opens its stream with, which the registry
/// decides again (Story 11.4): GraphQL over SSE carries one operation in its opening request. A
/// route that opens no stream, and a batch, which is no stream, keep none.
fn streamed(
    route: &RouteState,
    mut operations: Vec<GraphQlOperation>,
) -> Option<Arc<GraphQlOperation>> {
    if !route.fields.flags().streaming() || operations.len() != 1 {
        return None;
    }
    operations.pop().map(Arc::new)
}

/// Records what the decision knows and turns a refusal of it into the refusal of the request.
fn admit(traced: TracedAuthorization, seen: &mut Observed) -> Result<(), Refusal> {
    let TracedAuthorization {
        authorization,
        trace,
        denied,
        audit_slot,
    } = traced;
    seen.decision(trace, denied);
    seen.audit_mode(matches!(authorization, Authorization::WouldDeny(_)));
    seen.hold_audit_slot(audit_slot);
    permitted(authorization)
}

/// The route that serves `POST` on the path of a request that used another method, when it is a
/// GraphQL route: the request is answered 405 with `Allow: POST`.
pub(super) fn post_route<'snapshot>(
    snapshot: &'snapshot Arc<dyn PolicySnapshot>,
    parts: &Parts,
    method: HttpMethod,
    path: &NormalizedPath,
) -> Option<&'snapshot RouteState> {
    if method == HttpMethod::Post {
        return None;
    }
    route_of(snapshot, parts, HttpMethod::Post, path).filter(|route| route.fields.flags().graphql())
}

/// 415 unless the body is declared `application/json`, with or without parameters, and declared
/// once: two `Content-Type` headers could be read differently by the gateway and the upstream.
fn content_type(headers: &HeaderMap) -> Result<(), Refusal> {
    if headers.get_all(CONTENT_TYPE).iter().count() > 1 {
        return Err(Refusal::UnsupportedMediaType);
    }
    let declared = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    match declared {
        Some(media_type) if media_type.eq_ignore_ascii_case("application/json") => Ok(()),
        _ => Err(Refusal::UnsupportedMediaType),
    }
}

/// How long the body of a request on a streaming GraphQL route may take to arrive: the route has no
/// request timeout then, and a client must still not hold the task and the buffer for ever.
const STREAMING_BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The time the whole body may take to arrive: the request timeout of the route, which is what the
/// forwarder holds every other body to, or a fixed time on a streaming route.
fn body_read_timeout(route: &RouteState) -> Duration {
    if route.fields.flags().streaming() {
        STREAMING_BODY_READ_TIMEOUT
    } else {
        Duration::from_millis(u64::from(route.fields.timeouts().request_ms()))
    }
}

/// The body in memory: 413 when it is above `limit` bytes, 400 when it cannot be read, and the
/// response timeout of the forwarder when it has not arrived within `timeout`.
async fn buffer(body: Body, limit: u64, timeout: Duration) -> Result<Bytes, Refusal> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let collected = tokio::time::timeout(timeout, Limited::new(body, limit).collect())
        .await
        .map_err(|_elapsed| Refusal::Failed(ForwardError::ResponseTimeout))?;
    match collected {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(error) if error.downcast_ref::<LengthLimitError>().is_some() => {
            Err(Refusal::PayloadTooLarge)
        }
        Err(_unreadable) => Err(Refusal::BadRequest("The request body cannot be read.")),
    }
}

/// An object whose members are all distinct: a member given twice is an error.
struct Distinct(Map<String, Value>);

impl<'de> Deserialize<'de> for Distinct {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(Members)
    }
}

/// Reads the members of an object one by one and refuses a repeated name.
struct Members;

impl<'de> Visitor<'de> for Members {
    type Value = Distinct;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Distinct, A::Error> {
        let mut members = Map::new();
        while let Some(name) = map.next_key::<String>()? {
            let value = map.next_value::<Value>()?;
            if members.insert(name, value).is_some() {
                return Err(A::Error::custom("a member is given twice"));
            }
        }
        Ok(Distinct(members))
    }
}

/// The operations of the body: one object, or an array of at most [`MAX_BATCH_OPERATIONS`].
fn decode(bytes: &[u8]) -> Result<Vec<GraphQlOperation>, Refusal> {
    let batch = bytes
        .iter()
        .find(|byte| !byte.is_ascii_whitespace())
        .is_some_and(|first| *first == b'[');
    let envelopes: Vec<Distinct> = if batch {
        serde_json::from_slice(bytes).map_err(|_error| invalid("The body is not valid JSON."))?
    } else {
        vec![
            serde_json::from_slice(bytes)
                .map_err(|_error| invalid("The body is not valid JSON."))?,
        ]
    };
    if envelopes.is_empty() || envelopes.len() > MAX_BATCH_OPERATIONS {
        return Err(invalid("A batch holds from 1 to 10 operations."));
    }
    envelopes
        .into_iter()
        .map(|Distinct(members)| operation(&members))
        .collect()
}

/// The operation of one envelope.
fn read_operation(members: &Map<String, Value>) -> Result<GraphQlOperation, &'static str> {
    if members.keys().any(|name| !MEMBERS.contains(&name.as_str())) {
        return Err("The request has a member that GraphQL does not define.");
    }
    if persisted(members.get("extensions")) {
        return Err("Persisted queries are not accepted.");
    }
    let document = match members.get("query") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        _ => return Err("The query must be a non-empty string."),
    };
    let operation_name = match members.get("operationName") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_other) => return Err("The operationName must be a string."),
    };
    match members.get("variables") {
        None | Some(Value::Null | Value::Object(_)) => {}
        Some(_other) => return Err("The variables must be an object."),
    }
    Ok(GraphQlOperation {
        document,
        operation_name,
    })
}

fn operation(members: &Map<String, Value>) -> Result<GraphQlOperation, Refusal> {
    read_operation(members).map_err(invalid)
}

/// The operation of the payload of a `subscribe` or `start` message of a GraphQL socket.
///
/// The envelope rules of a request apply (Story 11.3): a payload with a persisted query, a member
/// GraphQL does not define, a member given twice or no non-empty `query` is refused. The text of
/// the error is the detail of the refusal.
///
/// # Errors
///
/// The detail of the refusal.
pub fn decode_operation(text: &str) -> Result<GraphQlOperation, &'static str> {
    const INVALID: &str = "The payload is not a valid GraphQL request.";
    let Distinct(members) = serde_json::from_str(text).map_err(|_error| INVALID)?;
    read_operation(&members)
}

/// Whether `extensions` names a persisted query, or is not an object.
fn persisted(extensions: Option<&Value>) -> bool {
    match extensions {
        None | Some(Value::Null) => false,
        Some(Value::Object(members)) => members.contains_key("persistedQuery"),
        Some(_other) => true,
    }
}

const fn invalid(detail: &'static str) -> Refusal {
    Refusal::BadRequest(detail)
}

/// 400 `malformed_graphql_request`.
pub(super) fn bad_request(detail: &'static str) -> Response {
    Problem {
        r#type: TYPE_MALFORMED_GRAPHQL_REQUEST,
        ..Problem::new(StatusCode::BAD_REQUEST).with_detail(detail)
    }
    .into_response()
}

/// 405 with `Allow: POST`.
pub(super) fn method_not_allowed() -> Response {
    let mut response = Problem::new(StatusCode::METHOD_NOT_ALLOWED)
        .with_detail("A GraphQL operation is sent with POST.")
        .into_response();
    response
        .headers_mut()
        .insert(ALLOW, HeaderValue::from_static("POST"));
    response
}

/// 415.
pub(super) fn unsupported_media_type() -> Response {
    Problem::new(StatusCode::UNSUPPORTED_MEDIA_TYPE)
        .with_detail("A GraphQL request is application/json.")
        .into_response()
}

/// 413.
pub(super) fn payload_too_large() -> Response {
    Problem::new(StatusCode::PAYLOAD_TOO_LARGE)
        .with_detail("The request body is above the limit of the route.")
        .into_response()
}

#[cfg(test)]
mod tests;
