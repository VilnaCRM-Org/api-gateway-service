//! The REST half of the corpus: the paths, the framing and the headers of a request to a route
//! that is not GraphQL.

use super::{Authorized, Case, Expect, Rig};
use crate::gateway_pipeline::{GOOD, HOST};

/// A `GET` of `target` by the subject `GOOD`, with `extra` header lines (each ends in a CRLF) and
/// no body.
fn get(target: &str, extra: &str) -> Vec<u8> {
    format!(
        "GET {target} HTTP/1.1\r\nhost: {HOST}\r\nauthorization: Bearer {GOOD}\r\n{extra}connection: close\r\n\r\n"
    )
    .into_bytes()
}

/// Paths that decode to something else than they show, or to something that two parsers could read
/// in two ways: refused with 400 and never forwarded.
const REFUSED_PATHS: &[(&str, &str)] = &[
    ("double-encoded dots", "/api/users/%252e%252e"),
    ("double-encoded upper-case dots", "/api/users/%252E%252E"),
    ("double-encoded slash", "/api/users/a%252Fb"),
    ("double-encoded percent", "/api/users/%2525"),
    ("single and double encoding mixed", "/api/users/%2e%252e"),
    ("second decode of a letter", "/api/%2575sers/1"),
    ("second decode of a digit", "/api/users/%2531"),
    ("encoded dots", "/api/users/%2e%2e"),
    ("one encoded dot", "/api/users/%2E"),
    ("dot segment", "/api/users/./1"),
    ("dot-dot segment", "/api/users/1/.."),
    ("encoded slash", "/api/users/a%2Fb"),
    ("lower-case encoded slash", "/api/users/a%2fb"),
    ("encoded backslash", "/api/users/a%5Cb"),
    ("lower-case encoded backslash", "/api/users/a%5cb"),
    ("literal backslash", "/api/users/a\\b"),
    ("encoded percent", "/api/users/%25"),
    ("encoded NUL", "/api/users/a%00b"),
    ("encoded line feed", "/api/users/a%0Ab"),
    ("encoded CRLF", "/api/users/a%0D%0Ab"),
    ("overlong encoding of a slash", "/api/users/%C0%AF"),
    ("bytes that are no UTF-8", "/api/users/%FF"),
    ("truncated escape", "/api/users/%2"),
    ("escape that is no hexadecimal", "/api/users/%zz"),
];

/// Paths that are read one way only: forwarded in their canonical form, which the upstream decodes
/// once, to the segments that were authorized.
const RELAYED_PATHS: &[(&str, &str, &str)] = &[
    ("plain path", "/api/users/1", "/api/users/1"),
    ("repeated slashes", "//api//users///1", "/api/users/1"),
    ("trailing slash", "/api/users/1/", "/api/users/1"),
    (
        "encoded unreserved character",
        "/api/users/%7Euser",
        "/api/users/~user",
    ),
    ("encoded letters", "/api/users/%61%62", "/api/users/ab"),
    (
        "path parameter",
        "/api/users/1;admin=true",
        "/api/users/1%3Badmin%3Dtrue",
    ),
    (
        "encoded semicolon",
        "/api/users/1%3Badmin",
        "/api/users/1%3Badmin",
    ),
    (
        "dot-dot with a path parameter",
        "/api/users/..;",
        "/api/users/..%3B",
    ),
    ("colon", "/api/users/a:b", "/api/users/a%3Ab"),
    ("at sign", "/api/users/a@b", "/api/users/a%40b"),
    ("plus", "/api/users/a+b", "/api/users/a%2Bb"),
    ("non-ASCII letter", "/api/users/%C3%A9", "/api/users/%C3%A9"),
    (
        "query that holds encodings",
        "/api/users/1?x=%252e%252e&y=%2f",
        "/api/users/1?x=%252e%252e&y=%2f",
    ),
];

fn path_cases() -> Vec<Case> {
    let refused = REFUSED_PATHS
        .iter()
        .map(|(name, target)| Case::new(name, get(target, ""), Expect::Refused(400)));
    let relayed = RELAYED_PATHS.iter().map(|(name, target, forwarded)| {
        Case::new(
            name,
            get(target, ""),
            Expect::Relayed(Authorized::get(forwarded)),
        )
    });
    let long = format!("/api/users/{}", "a".repeat(2_048));
    refused
        .chain(relayed)
        .chain([
            Case::new("path above 2048 bytes", get(&long, ""), Expect::Refused(400)),
            Case::new(
                "path that names another host",
                get("//evil.test/api/users/1", ""),
                Expect::Refused(404),
            ),
            Case::new(
                "asterisk form",
                format!("OPTIONS * HTTP/1.1\r\nhost: {HOST}\r\nconnection: close\r\n\r\n")
                    .into_bytes(),
                Expect::Refused(400),
            ),
            Case::new(
                "absolute form that names another host",
                format!(
                    "GET http://other.example.test/api/users/1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: Bearer {GOOD}\r\nconnection: close\r\n\r\n"
                )
                .into_bytes(),
                Expect::Relayed(Authorized::get("/api/users/1")),
            ),
        ])
        .collect()
}

/// The tails of a request whose length can be read in two ways, or whose header block can be read
/// in two ways: refused with 400. Each tail follows the header lines of a plain `GET`.
const REFUSED_FRAMING: &[(&str, &str)] = &[
    (
        "length, then chunked",
        "content-length: 4\r\ntransfer-encoding: chunked\r\n\r\n0\r\n\r\n",
    ),
    (
        "chunked, then length",
        "transfer-encoding: chunked\r\ncontent-length: 4\r\n\r\n0\r\n\r\n",
    ),
    (
        "length and a tab before chunked",
        "content-length: 4\r\ntransfer-encoding:\tchunked\r\n\r\n0\r\n\r\n",
    ),
    (
        "length and identity",
        "content-length: 4\r\ntransfer-encoding: identity\r\n\r\nabcd",
    ),
    (
        "length and a list of encodings",
        "content-length: 4\r\ntransfer-encoding: chunked, identity\r\n\r\nabcd",
    ),
    (
        "length and an unknown encoding",
        "content-length: 4\r\ntransfer-encoding: xchunked\r\n\r\nabcd",
    ),
    (
        "two different lengths",
        "content-length: 4\r\ncontent-length: 5\r\n\r\nabcd",
    ),
    ("a list of lengths", "content-length: 4, 5\r\n\r\nabcd"),
    ("a signed length", "content-length: +4\r\n\r\nabcd"),
    ("a negative length", "content-length: -1\r\n\r\n"),
    ("a hexadecimal length", "content-length: 0x4\r\n\r\nabcd"),
    ("a length that is no number", "content-length: four\r\n\r\n"),
    ("a space before the colon", "content-length : 4\r\n\r\nabcd"),
    ("a folded header", "x-folded: a\r\n b\r\n\r\n"),
    ("a folded length", "content-length: 4\r\n 5\r\n\r\nabcd"),
    (
        "a folded identity claim",
        "x-a: 1\r\n\tx-iam-subject: forged\r\n\r\n",
    ),
    ("a space in a header name", "x iam: 1\r\n\r\n"),
    ("a NUL in a header value", "x-a: a\0b\r\n\r\n"),
    (
        "a lone carriage return in a header value",
        "x-a: a\rb\r\n\r\n",
    ),
];

fn framing_cases() -> Vec<Case> {
    let head = format!(
        "GET /api/users/1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: Bearer {GOOD}\r\nconnection: close\r\n"
    );
    let refused = REFUSED_FRAMING.iter().map(|(name, tail)| {
        Case::new(
            name,
            format!("{head}{tail}").into_bytes(),
            Expect::Refused(400),
        )
    });
    let oversized = format!("{head}x-padding: {}\r\n\r\n", "a".repeat(17 * 1024));
    refused
        .chain([Case::new(
            "header block above 16 KiB",
            oversized.into_bytes(),
            Expect::Refused(431),
        )])
        .collect()
}

/// Requests whose framing is legitimate and read the same on both sides.
fn read_alike_cases() -> Vec<Case> {
    let request = |tail: &str| {
        format!(
            "GET /api/users/1 HTTP/1.1\r\nhost: {HOST}\r\nauthorization: Bearer {GOOD}\r\n{tail}"
        )
        .into_bytes()
    };
    let first = Authorized::with_body("GET", "/api/users/1", "abc");
    vec![
        Case::new(
            "a body with its length",
            request("content-length: 4\r\nconnection: close\r\n\r\nabcd"),
            Expect::Relayed(Authorized::with_body("GET", "/api/users/1", "abcd")),
        ),
        // The HTTP client of the forwarder sends no body for a `GET` whose length is not declared:
        // the chunked bytes never reach the upstream, which reads the one request that was
        // authorized, without a body.
        Case::new(
            "a chunked body",
            request("transfer-encoding: chunked\r\nconnection: close\r\n\r\n4\r\nabcd\r\n0\r\n\r\n"),
            Expect::Relayed(Authorized::get("/api/users/1")),
        ),
        Case::new(
            "bytes after the declared length are a request of their own",
            request(&format!(
                "content-length: 3\r\n\r\nabcGET /api/users/2 HTTP/1.1\r\nhost: {HOST}\r\nconnection: close\r\n\r\n"
            )),
            Expect::Pipelined(first, 401),
        ),
        Case::new(
            "a request hidden in a body that declares no length",
            request(&format!(
                "content-length: 0\r\n\r\nGET /api/users/2 HTTP/1.1\r\nhost: {HOST}\r\nconnection: close\r\n\r\n"
            )),
            Expect::Pipelined(Authorized::get("/api/users/1"), 401),
        ),
        Case::new(
            "lines that end in a bare line feed",
            format!(
                "GET /api/users/1 HTTP/1.1\nhost: {HOST}\nauthorization: Bearer {GOOD}\nconnection: close\n\n"
            )
            .into_bytes(),
            Expect::Either(400, Authorized::get("/api/users/1")),
        ),
    ]
}

/// Header lines with which a client claims an identity, an address or a host, under every
/// spelling an upstream framework might fold into a header of the gateway.
const FORGED_CLAIMS: &str = "x-iam-subject: forged\r\nX-IAM-Subject: forged\r\nx_iam_subject: forged\r\nx-iam_session: forged\r\nx-iam-policy-version: forged\r\nx-forwarded-for: 6.6.6.6\r\nx_forwarded_for: 6.6.6.6\r\nx_forwarded_host: forged\r\nforwarded: for=6.6.6.6\r\n";

fn header_cases() -> Vec<Case> {
    vec![Case::new(
        "forged identity claims under every spelling",
        get("/api/users/1", FORGED_CLAIMS),
        Expect::Relayed(Authorized::get("/api/users/1")),
    )]
}

#[tokio::test]
async fn every_path_of_the_corpus_is_refused_or_read_identically() {
    let rig = Rig::rest().await;

    rig.prove_all(path_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn every_framing_trick_of_the_corpus_is_refused_or_read_identically() {
    let rig = Rig::rest().await;

    rig.prove_all(framing_cases()).await;
    rig.prove_all(read_alike_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn no_claim_of_the_client_reaches_the_upstream_under_any_spelling() {
    let rig = Rig::rest().await;

    rig.prove_all(header_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn a_path_that_decodes_to_an_allowed_operation_only_after_a_second_decode_is_a_400() {
    let rig = Rig::rest().await;
    let cases = [
        "/api/%2575sers/1",
        "/api/users/%2531",
        "/api/users/%252e%252e",
    ]
    .iter()
    .map(|target| Case::new(target, get(target, ""), Expect::Refused(400)))
    .collect();

    rig.prove_all(cases).await;

    rig.finish().await;
}
