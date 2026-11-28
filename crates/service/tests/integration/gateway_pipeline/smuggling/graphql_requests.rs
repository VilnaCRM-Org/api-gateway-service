//! The GraphQL half of the corpus: bodies, media types, methods and routes of a request to a
//! GraphQL route. A body is either refused with 400 or read by the upstream byte for byte as the
//! gateway read it.

use super::{Authorized, Case, Expect, Rig};
use crate::gateway_pipeline::{GOOD, HOST};

const DOCUMENT: &str = "{ orders { id } }";
const JSON: &str = "content-type: application/json\r\n";

/// A request with the `headers` (each ends in a CRLF) and the `body`.
fn request(method: &str, target: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut wire = format!(
        "{method} {target} HTTP/1.1\r\nhost: {HOST}\r\nauthorization: Bearer {GOOD}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire
}

/// A `POST` of `body` to the GraphQL route, as JSON.
fn json(body: &[u8]) -> Vec<u8> {
    request("POST", "/api/graphql", JSON, body)
}

fn forwarded(body: &str) -> Authorized {
    Authorized::post("/api/graphql", body)
}

/// Bodies that are no request the gateway accepts: refused with 400, and the upstream reads
/// nothing.
const REFUSED_BODIES: &[(&str, &str)] = &[
    (
        "two query members",
        r#"{"query":"{ orders { id } }","query":"{ orders { total } }"}"#,
    ),
    (
        "two query members, one with an escaped name",
        r#"{"query":"{ orders { id } }","\u0071uery":"{ orders { total } }"}"#,
    ),
    (
        "two operationName members",
        r#"{"query":"{ orders { id } }","operationName":"a","operationName":"b"}"#,
    ),
    (
        "two variables members",
        r#"{"query":"{ orders { id } }","variables":{},"variables":{}}"#,
    ),
    (
        "two extensions members",
        r#"{"query":"{ orders { id } }","extensions":{},"extensions":{}}"#,
    ),
    (
        "only a persisted-query hash",
        r#"{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ab"}}}"#,
    ),
    (
        "a document and a persisted-query hash",
        r#"{"query":"{ orders { id } }","extensions":{"persistedQuery":{"version":1,"sha256Hash":"ab"}}}"#,
    ),
    (
        "extensions that are no object",
        r#"{"query":"{ orders { id } }","extensions":1}"#,
    ),
    ("a document id", r#"{"documentId":"abc"}"#),
    ("a query id", r#"{"queryId":"abc"}"#),
    (
        "a document and a document id",
        r#"{"query":"{ orders { id } }","documentId":"abc"}"#,
    ),
    ("an id member", r#"{"id":"abc"}"#),
    ("an empty query", r#"{"query":""}"#),
    ("no query", "{}"),
    ("a null query", r#"{"query":null}"#),
    (
        "a query that is an array",
        r#"{"query":["{ orders { id } }"]}"#,
    ),
    ("a query that is a number", r#"{"query":1}"#),
    (
        "a member in another case",
        r#"{"Query":"{ orders { id } }"}"#,
    ),
    (
        "an unknown member",
        r#"{"query":"{ orders { id } }","debug":true}"#,
    ),
    (
        "an operation name that is a number",
        r#"{"query":"{ orders { id } }","operationName":1}"#,
    ),
    (
        "variables that are an array",
        r#"{"query":"{ orders { id } }","variables":[]}"#,
    ),
    (
        "variables that are a string",
        r#"{"query":"{ orders { id } }","variables":"x"}"#,
    ),
    ("a form body", "query=%7B%20orders%20%7B%20id%20%7D%20%7D"),
    (
        "two documents in a row",
        r#"{"query":"{ orders { id } }"}{"query":"{ orders { total } }"}"#,
    ),
    (
        "garbage after the document",
        r#"{"query":"{ orders { id } }"} x"#,
    ),
    ("a truncated document", r#"{"query":"{ orders { id } }""#),
    ("an empty body", ""),
    (
        "a byte order mark",
        "\u{feff}{\"query\":\"{ orders { id } }\"}",
    ),
    ("a number", "1"),
    ("a string", r#""{ orders { id } }""#),
    ("null", "null"),
    ("an empty batch", "[]"),
    ("a batch of numbers", "[1]"),
    ("a batch in a batch", r#"[[{"query":"{ orders { id } }"}]]"#),
    (
        "a batch with an empty query",
        r#"[{"query":"{ orders { id } }"},{"query":""}]"#,
    ),
    (
        "a batch with two query members in one operation",
        r#"[{"query":"{ orders { id } }","query":"{ orders { id } }"}]"#,
    ),
    (
        "a batch with a persisted query",
        r#"[{"query":"{ orders { id } }"},{"extensions":{"persistedQuery":{"sha256Hash":"ab"}}}]"#,
    ),
];

/// Bodies that are read one way only: the upstream reads the bytes the gateway authorized.
const RELAYED_BODIES: &[(&str, &str)] = &[
    ("a plain document", r#"{"query":"{ orders { id } }"}"#),
    (
        "every member",
        r#"{"query":"query A { orders { id } }","operationName":"A","variables":{"a":1},"extensions":{}}"#,
    ),
    (
        "two members of the variables with one name",
        r#"{"query":"{ orders { id } }","variables":{"a":1,"a":2}}"#,
    ),
    (
        "a member with an escaped name",
        r#"{"\u0071uery":"{ orders { id } }"}"#,
    ),
    (
        "an escaped letter of the document",
        r#"{"query":"{ orders { \u0069d } }"}"#,
    ),
    (
        "null variables",
        r#"{"query":"{ orders { id } }","variables":null}"#,
    ),
    (
        "white space around the body",
        " \n{\"query\":\"{ orders { id } }\"}\n",
    ),
];

/// A batch of `size` operations.
fn batch(size: usize) -> String {
    let operations = vec![serde_json::json!({ "query": DOCUMENT }); size];
    serde_json::Value::from(operations).to_string()
}

fn body_cases() -> Vec<Case> {
    let refused = REFUSED_BODIES
        .iter()
        .map(|(name, body)| Case::new(name, json(body.as_bytes()), Expect::Refused(400)));
    let relayed = RELAYED_BODIES.iter().map(|(name, body)| {
        Case::new(
            name,
            json(body.as_bytes()),
            Expect::Relayed(forwarded(body)),
        )
    });
    refused.chain(relayed).collect()
}

/// Bodies the corpus builds: batches at and above the cap, bytes that are no UTF-8, a body deeper
/// than the parser reads, a body above the limit of the route.
fn built_body_cases() -> Vec<Case> {
    let deep = format!(
        r#"{{"query":"{DOCUMENT}","variables":{{"a":{}{}}}}}"#,
        "[".repeat(200),
        "]".repeat(200)
    );
    let large = format!(
        r#"{{"query":"{DOCUMENT}","variables":{{"pad":"{}"}}}}"#,
        "x".repeat(65 * 1024)
    );
    vec![
        Case::new(
            "a batch at the cap",
            json(batch(10).as_bytes()),
            Expect::Relayed(forwarded(&batch(10))),
        ),
        Case::new(
            "a batch above the cap",
            json(batch(11).as_bytes()),
            Expect::Refused(400),
        ),
        Case::new(
            "bytes that are no UTF-8",
            json(b"{\"query\":\"{ orders { id } }\",\"variables\":{\"a\":\"\xFF\"}}"),
            Expect::Refused(400),
        ),
        Case::new(
            "nesting beyond what the parser reads",
            json(deep.as_bytes()),
            Expect::Refused(400),
        ),
        Case::new(
            "a body above the limit",
            json(large.as_bytes()),
            Expect::Refused(413),
        ),
    ]
}

/// Declarations of the media type of the body that the gateway refuses with 415.
const REFUSED_MEDIA: &[(&str, &str)] = &[
    ("plain text", "content-type: text/plain\r\n"),
    ("a longer media type", "content-type: application/jsonx\r\n"),
    (
        "a GraphQL media type",
        "content-type: application/graphql\r\n",
    ),
    (
        "a form",
        "content-type: application/x-www-form-urlencoded\r\n",
    ),
    (
        "a multipart body",
        "content-type: multipart/form-data; boundary=x\r\n",
    ),
    (
        "a list of media types",
        "content-type: application/json, text/plain\r\n",
    ),
    ("no media type", ""),
    (
        "two media types",
        "content-type: application/json\r\ncontent-type: text/plain\r\n",
    ),
];

/// Declarations that are JSON, and headers that the upstream may read besides.
const RELAYED_MEDIA: &[(&str, &str)] = &[
    (
        "a charset",
        "content-type: application/json; charset=utf-8\r\n",
    ),
    ("upper case", "content-type: APPLICATION/JSON\r\n"),
    (
        "a stream asked for in the opening request",
        "content-type: application/json\r\naccept: text/event-stream\r\n",
    ),
    (
        "a token header of the single-connection mode",
        "content-type: application/json\r\nx-graphql-event-stream-token: abc\r\n",
    ),
];

/// Media types: only JSON, declared once.
fn media_type_cases() -> Vec<Case> {
    let body = format!(r#"{{"query":"{DOCUMENT}"}}"#);
    let sent = |headers: &str| request("POST", "/api/graphql", headers, body.as_bytes());
    let refused = REFUSED_MEDIA
        .iter()
        .map(|(name, headers)| Case::new(name, sent(headers), Expect::Refused(415)));
    let relayed = RELAYED_MEDIA
        .iter()
        .map(|(name, headers)| Case::new(name, sent(headers), Expect::Relayed(forwarded(&body))));
    refused.chain(relayed).collect()
}

/// Methods: a GraphQL route answers `POST` only, so an operation never travels in a URL and the
/// reservation of the single-connection mode of `graphql-sse` is refused.
fn method_cases() -> Vec<Case> {
    let query = "?query=%7B%20orders%20%7B%20id%20%7D%20%7D";
    let reservation = "x-graphql-event-stream-token: abc\r\n";
    vec![
        Case::new(
            "a GET with the operation in the URL",
            request("GET", &format!("/api/graphql{query}"), "", b""),
            Expect::Refused(405),
        ),
        Case::new(
            "a GET without an operation",
            request("GET", "/api/graphql", "accept: text/event-stream\r\n", b""),
            Expect::Refused(405),
        ),
        Case::new(
            "a reservation of the single-connection mode",
            request("PUT", "/api/graphql", reservation, b""),
            Expect::Refused(405),
        ),
        Case::new(
            "a reservation with a body",
            request(
                "PUT",
                "/api/graphql",
                &format!("{JSON}{reservation}"),
                b"{}",
            ),
            Expect::Refused(405),
        ),
        Case::new(
            "a PATCH with a document",
            request("PATCH", "/api/graphql", JSON, DOCUMENT.as_bytes()),
            Expect::Refused(405),
        ),
        Case::new(
            "a DELETE",
            request("DELETE", "/api/graphql", "", b""),
            Expect::Refused(405),
        ),
    ]
}

/// Paths and query strings of the GraphQL route: the path is canonical and no query string is
/// forwarded, because an upstream framework may read any spelling of a name as an operation.
fn route_cases() -> Vec<Case> {
    let body = format!(r#"{{"query":"{DOCUMENT}"}}"#);
    let post = |target: &str| request("POST", target, JSON, body.as_bytes());
    let relayed = [
        (
            "a query string with a document",
            "/api/graphql?query=%7B%20orders%20%7B%20id%20%7D%20%7D",
        ),
        (
            "a query string with an encoded name",
            "/api/graphql?%71uery=x",
        ),
        ("a trailing slash", "/api/graphql/"),
        ("repeated slashes", "//api//graphql"),
        ("an encoded letter", "/api/%67raphql"),
    ];
    let refused = [
        ("an encoded slash", "/api/graphql%2F", 400),
        ("a second decode", "/api/graphql%252e", 400),
        ("a dot segment", "/api/graphql/.", 400),
        ("a path parameter", "/api/graphql;x=1", 404),
    ];
    let relayed = relayed
        .iter()
        .map(|(name, target)| Case::new(name, post(target), Expect::Relayed(forwarded(&body))));
    let refused = refused
        .iter()
        .map(|(name, target, status)| Case::new(name, post(target), Expect::Refused(*status)));
    relayed.chain(refused).collect()
}

/// Framing of a request to the GraphQL route.
fn framing_cases() -> Vec<Case> {
    let head = format!(
        "POST /api/graphql HTTP/1.1\r\nhost: {HOST}\r\nauthorization: Bearer {GOOD}\r\n{JSON}"
    );
    let first = r#"{"query":"{ orders"#;
    let second = r#" { id } }"}"#;
    let chunks = format!(
        "{head}transfer-encoding: chunked\r\nconnection: close\r\n\r\n{:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\n\r\n",
        first.len(),
        second.len()
    );
    let both = format!(
        "{head}content-length: 4\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n0\r\n\r\n"
    );
    let whole = r#"{"query":"{ orders { id } }"}"#;
    let hidden = format!(
        "{head}content-length: {}\r\n\r\n{whole}GET /api/users/1 HTTP/1.1\r\nhost: {HOST}\r\nconnection: close\r\n\r\n",
        whole.len()
    );
    vec![
        Case::new(
            "a document in two chunks",
            chunks.into_bytes(),
            Expect::Relayed(forwarded(&format!("{first}{second}"))),
        ),
        Case::new(
            "a length and chunks",
            both.into_bytes(),
            Expect::Refused(400),
        ),
        Case::new(
            "a request that follows the declared length",
            hidden.into_bytes(),
            Expect::Pipelined(forwarded(whole), 404),
        ),
    ]
}

#[tokio::test]
async fn every_graphql_body_of_the_corpus_is_refused_or_read_identically() {
    let rig = Rig::graphql().await;

    rig.prove_all(body_cases()).await;
    rig.prove_all(built_body_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn every_media_type_method_and_route_of_the_corpus_is_refused_or_read_identically() {
    let rig = Rig::graphql().await;

    rig.prove_all(media_type_cases()).await;
    rig.prove_all(method_cases()).await;
    rig.prove_all(route_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn every_framing_trick_on_a_graphql_route_is_refused_or_read_identically() {
    let rig = Rig::graphql().await;

    rig.prove_all(framing_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn a_graphql_body_with_two_query_members_is_a_400_and_never_forwarded() {
    let rig = Rig::graphql().await;
    let body = r#"{"query":"{ orders { id } }","query":"{ orders { total } }"}"#;

    rig.prove(&Case::new(
        "two query members",
        json(body.as_bytes()),
        Expect::Refused(400),
    ))
    .await;

    rig.finish().await;
}

#[tokio::test]
async fn a_graphql_body_with_only_a_persisted_query_hash_is_a_400_and_never_forwarded() {
    let rig = Rig::graphql().await;
    let body = r#"{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ab"}}}"#;

    rig.prove(&Case::new(
        "a persisted query",
        json(body.as_bytes()),
        Expect::Refused(400),
    ))
    .await;

    rig.finish().await;
}
