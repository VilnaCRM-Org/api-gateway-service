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
//! reaches an upstream without a document that the gateway authorized.
//!
//! A federated route (Story 7.5 of issue #27, ADR 0034) also accepts
//! `extensions.persistedQuery` with `version` 1 and a `sha256Hash`: the hash is resolved to its
//! trusted document from the snapshot, that document is authorized, and the body forwarded holds
//! it in `query`, without the extension. An unknown hash is refused 400 `persisted_query_not_found`,
//! a `query` that differs from the registered document 400 `malformed_graphql_request`, and an
//! inline document on a route flagged `trustedDocumentsOnly` 403 `trusted_document_required`. A top-level member given
//! twice is refused, because two parsers could read the two values differently. A JSON array is a
//! batch of at most [`MAX_BATCH_OPERATIONS`] operations.
//!
//! The decision of a federated request of one operation may name the subgraph upstream that
//! answers it alone (Story 8.6 of issue #27); it is kept for the target of the request while
//! `GATEWAY_FEDERATION_BYPASS` is on and the `variables` of the request hold values the router
//! would coerce to the declared types (QA-3), and the body forwarded there is the same authorized
//! body.

use std::sync::Arc;
use std::time::Duration;

use super::super::upstream::payload::unread_in_time;
use super::access::Observed;
use super::{Identified, Matched, Pipeline, Refusal, permitted, route_of};
use axum::body::{Body, Bytes};
use axum::http::header::{ALLOW, CONTENT_TYPE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use iam_application::{
    Authorization, FederatedAuthorization, GraphQlAuthorization, GraphQlOperation,
    MAX_BATCH_OPERATIONS, Principal, TracedAuthorization,
};
use iam_domain::{
    DecisionReason, DocumentHash, ForwardError, HttpMethod, NormalizedPath, PolicySnapshot,
    RouteState,
};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use shared_application::http::Problem;

/// The `type` of the 400 problem of a body that is not a GraphQL request the gateway accepts.
pub(super) const TYPE_MALFORMED_GRAPHQL_REQUEST: &str = "/problems/malformed_graphql_request";

/// The `type` of the 400 problem of a persisted query whose hash names no trusted document.
pub(super) const TYPE_PERSISTED_QUERY_NOT_FOUND: &str = "/problems/persisted_query_not_found";

/// The `type` of the 403 problem of an inline document on a route flagged `trustedDocumentsOnly`.
pub(super) const TYPE_TRUSTED_DOCUMENT_REQUIRED: &str = "/problems/trusted_document_required";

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
    let authorized = authorize(pipeline, matched, &principal, body, seen).await?;
    Ok(Identified {
        principal: Some(principal),
        ..authorized
    })
}

/// The body, the stream operation and the bypass target of an authorized request, without its
/// principal, which the caller adds; the bypass target is dropped while
/// `GATEWAY_FEDERATION_BYPASS` is off, for a JSON array, even of one operation, which only the
/// router answers as a batch, and for variables the router might refuse.
async fn authorize(
    pipeline: &Pipeline,
    matched: &Matched<'_>,
    principal: &Principal,
    body: Body,
    seen: &mut Observed,
) -> Result<Identified, Refusal> {
    no_federated_stream(matched.route)?;
    content_type(&matched.parts.headers)?;
    let bytes = buffer(
        body,
        matched.route.fields.body_limit().bytes(),
        body_read_timeout(matched.route),
    )
    .await?;
    let Decoded {
        operations,
        body: bytes,
        batch,
        variables,
    } = decode(bytes, documents_of(matched))?;
    one_operation_per_stream(matched.route.fields.flags().streaming(), operations.len())?;
    let FederatedAuthorization {
        authorization,
        bypass,
    } = decide(pipeline, matched, principal, &operations).await;
    match authorization {
        GraphQlAuthorization::RateLimited => Err(Refusal::RateLimited(BUDGET_RETRY_SECONDS)),
        GraphQlAuthorization::Decided(traced) => {
            admit(traced, seen)?;
            Ok(Identified {
                principal: None,
                body: Body::from(bytes),
                operation: streamed(matched.route, operations),
                bypass: bypass.filter(|target| {
                    pipeline.federation_bypass
                        && !batch
                        && super::bypass::variables_fit(target, variables.as_ref())
                }),
            })
        }
    }
}

/// The decision on `operations`: against the supergraph of the snapshot on a federated route
/// (Story 5.4 of issue #27), with the bypass target of its plan (Story 8.6), and against the
/// catalogue of the route's service on any other, which never bypasses anything.
async fn decide(
    pipeline: &Pipeline,
    matched: &Matched<'_>,
    principal: &Principal,
    operations: &[GraphQlOperation],
) -> FederatedAuthorization {
    if matched.route.fields.flags().federated() {
        return pipeline
            .federated
            .authorize_routed(matched.request, principal, operations)
            .await;
    }
    let authorization = pipeline
        .authorizer
        .authorize_graphql(matched.request, principal, operations)
        .await;
    FederatedAuthorization {
        authorization,
        bypass: None,
    }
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
        .map_err(|_elapsed| Refusal::Failed(unread_in_time(ForwardError::ResponseTimeout)))?;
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

/// How the envelopes of a route name their documents.
#[derive(Clone, Copy)]
enum Documents<'snapshot> {
    /// Inline only: a per-service GraphQL route refuses a persisted query.
    Inline,
    /// A federated route (Story 7.5 of issue #27): a persisted query names a trusted document of
    /// `snapshot`, and an inline document is refused when `required` (`trustedDocumentsOnly`).
    Trusted {
        snapshot: &'snapshot dyn PolicySnapshot,
        required: bool,
    },
}

/// How the envelopes of the route of `matched` name their documents.
fn documents_of<'snapshot>(matched: &Matched<'snapshot>) -> Documents<'snapshot> {
    let flags = matched.route.fields.flags();
    if !flags.federated() {
        return Documents::Inline;
    }
    Documents::Trusted {
        snapshot: matched.request.snapshot.as_ref(),
        required: flags.trusted_documents_only(),
    }
}

/// One envelope as read: its operation, its members as they are forwarded, and whether a persisted
/// query was resolved into them.
struct Envelope {
    operation: GraphQlOperation,
    members: Map<String, Value>,
    resolved: bool,
}

/// The operations of the body, one object or an array of at most [`MAX_BATCH_OPERATIONS`], with
/// the body to forward: the bytes the client sent, or, once a persisted query was resolved, the
/// envelopes with the registered documents in `query` and without the extension, so the upstream
/// reads exactly what was authorized.
fn decode(bytes: Bytes, documents: Documents<'_>) -> Result<Decoded, Refusal> {
    let (batch, distinct) = envelopes(&bytes)?;
    let envelopes = distinct
        .into_iter()
        .map(|Distinct(members)| envelope(members, documents))
        .collect::<Result<Vec<_>, _>>()?;
    let resolved = envelopes.iter().any(|envelope| envelope.resolved);
    let variables = match envelopes.as_slice() {
        [envelope] if !batch => envelope.members.get("variables").cloned(),
        _ => None,
    };
    let (operations, members): (Vec<_>, Vec<_>) = envelopes
        .into_iter()
        .map(|envelope| (envelope.operation, Value::Object(envelope.members)))
        .unzip();
    let forwarded = if resolved {
        rewritten(batch, members)
    } else {
        bytes
    };
    Ok(Decoded {
        operations,
        body: forwarded,
        batch,
        variables,
    })
}

/// What [`decode`] reads from a body: its operations, the body to forward, whether the body is
/// a JSON array, however many operations it holds, and the `variables` member of a body of one
/// JSON object, which the bypass checks.
#[derive(Debug)]
struct Decoded {
    operations: Vec<GraphQlOperation>,
    body: Bytes,
    batch: bool,
    variables: Option<Value>,
}

/// Whether the body is a batch, and its envelopes.
fn envelopes(bytes: &[u8]) -> Result<(bool, Vec<Distinct>), Refusal> {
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
    Ok((batch, envelopes))
}

/// The body of the envelopes `members`: an array for a batch, the one object otherwise.
fn rewritten(batch: bool, mut members: Vec<Value>) -> Bytes {
    let body = if batch {
        Value::Array(members)
    } else {
        members.pop().unwrap_or_default()
    };
    Bytes::from(body.to_string())
}

/// One envelope, read as `documents` tells.
fn envelope(members: Map<String, Value>, documents: Documents<'_>) -> Result<Envelope, Refusal> {
    match documents {
        Documents::Inline => Ok(Envelope {
            operation: operation(&members)?,
            members,
            resolved: false,
        }),
        Documents::Trusted { snapshot, required } => trusted(members, snapshot, required),
    }
}

/// One envelope of a federated route: the trusted document its persisted query names, or its
/// inline document unless the route takes trusted documents only.
fn trusted(
    mut members: Map<String, Value>,
    snapshot: &dyn PolicySnapshot,
    required: bool,
) -> Result<Envelope, Refusal> {
    known_members(&members).map_err(invalid)?;
    let Some(hash) = persisted_hash(members.get("extensions")).map_err(invalid)? else {
        let operation = inline_operation(&members).map_err(invalid)?;
        if required {
            return Err(Refusal::TrustedDocumentRequired);
        }
        return Ok(Envelope {
            operation,
            members,
            resolved: false,
        });
    };
    let document = registered(snapshot, &hash).ok_or(Refusal::PersistedQueryNotFound)?;
    match members.get("query") {
        None => {}
        Some(Value::String(text)) if *text == document => {}
        Some(_other) => return Err(invalid("The query differs from the registered document.")),
    }
    let operation_name = operation_name(&members).map_err(invalid)?;
    members.insert("query".to_owned(), Value::String(document.clone()));
    without_persisted_query(&mut members);
    Ok(Envelope {
        operation: GraphQlOperation {
            document,
            operation_name,
        },
        members,
        resolved: true,
    })
}

/// The trusted document of `snapshot` registered under `hash`.
fn registered(snapshot: &dyn PolicySnapshot, hash: &str) -> Option<String> {
    let hash = DocumentHash::new(hash).ok()?;
    snapshot.trusted_document(&hash).map(str::to_owned)
}

/// The hash of the persisted query that `extensions` names, if it names one.
fn persisted_hash(extensions: Option<&Value>) -> Result<Option<String>, &'static str> {
    const MALFORMED: &str =
        "A persisted query is an object with the version 1 and a sha256Hash string.";
    let persisted = match extensions {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(members)) => members.get("persistedQuery"),
        Some(_other) => return Err("The extensions must be an object."),
    };
    let Some(persisted) = persisted else {
        return Ok(None);
    };
    let version = persisted.get("version").and_then(Value::as_u64);
    match persisted.get("sha256Hash") {
        Some(Value::String(hash)) if version == Some(1) => Ok(Some(hash.clone())),
        _ => Err(MALFORMED),
    }
}

/// `members` without `extensions.persistedQuery`, and without `extensions` once it is empty.
fn without_persisted_query(members: &mut Map<String, Value>) {
    let emptied = members
        .get_mut("extensions")
        .and_then(Value::as_object_mut)
        .is_some_and(|extensions| {
            extensions.shift_remove("persistedQuery");
            extensions.is_empty()
        });
    if emptied {
        members.shift_remove("extensions");
    }
}

/// The operation of one envelope of a per-service route or socket, which refuses a persisted query.
fn read_operation(members: &Map<String, Value>) -> Result<GraphQlOperation, &'static str> {
    known_members(members)?;
    if persisted(members.get("extensions")) {
        return Err("Persisted queries are not accepted.");
    }
    inline_operation(members)
}

/// Refuses a member that GraphQL does not define.
fn known_members(members: &Map<String, Value>) -> Result<(), &'static str> {
    if members.keys().any(|name| !MEMBERS.contains(&name.as_str())) {
        return Err("The request has a member that GraphQL does not define.");
    }
    Ok(())
}

/// The operation of an envelope that carries its document in `query`.
fn inline_operation(members: &Map<String, Value>) -> Result<GraphQlOperation, &'static str> {
    let document = match members.get("query") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        _ => return Err("The query must be a non-empty string."),
    };
    Ok(GraphQlOperation {
        document,
        operation_name: operation_name(members)?,
    })
}

/// The selected operation name of an envelope, once its `variables` are an object or absent.
fn operation_name(members: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    let operation_name = match members.get("operationName") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_other) => return Err("The operationName must be a string."),
    };
    match members.get("variables") {
        None | Some(Value::Null | Value::Object(_)) => Ok(operation_name),
        Some(_other) => Err("The variables must be an object."),
    }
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

/// 400 `persisted_query_not_found`.
pub(super) fn persisted_query_not_found() -> Response {
    Problem {
        r#type: TYPE_PERSISTED_QUERY_NOT_FOUND,
        ..Problem::new(StatusCode::BAD_REQUEST)
            .with_detail("No trusted document is registered under the hash of the persisted query.")
    }
    .into_response()
}

/// 403 `trusted_document_required`.
pub(super) fn trusted_document_required() -> Response {
    Problem {
        r#type: TYPE_TRUSTED_DOCUMENT_REQUIRED,
        ..Problem::new(StatusCode::FORBIDDEN)
            .with_detail("The route accepts only the hash of a trusted document.")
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
