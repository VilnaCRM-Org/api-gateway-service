//! The HTTP/2 half of the corpus: requests that a client library would never write, sent as raw
//! frames. A request that the HTTP/2 layer rejects is reset or answered 400; one that gets past it
//! with an abused `:path` or `:authority` is refused by the pipeline, or read identically by the
//! upstream.

use std::net::SocketAddr;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::{Authorized, LIMIT, Rig, connect, read_identically};
use crate::gateway_pipeline::{GOOD, HOST};

const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const HEADERS: u8 = 0x1;
const RST_STREAM: u8 = 0x3;
const SETTINGS: u8 = 0x4;
const GOAWAY: u8 = 0x7;
const ACK: u8 = 0x1;
const END_STREAM_AND_HEADERS: u8 = 0x5;

/// What a raw client got for the request it sent on stream 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    /// A response with the status, when its first header field names one that the table of
    /// HPACK knows.
    Status(u16),
    /// A response whose first header field is spelt out.
    Other,
    /// The stream or the connection was reset, or closed.
    Reset,
    /// Nothing came, and nothing closed.
    Hung,
}

/// What must follow the frames of a case.
#[derive(Debug, Clone, Copy)]
enum Expect {
    /// The pipeline answers with the status and the upstream reads nothing.
    Status(u16),
    /// The request is reset, or answered 400 or 404, and the upstream reads nothing.
    Refused,
    /// The request is relayed and the upstream read the path.
    Relayed(&'static str),
    /// The request is refused as above, or relayed and read identically.
    Safe(&'static str),
}

#[derive(Debug)]
struct Case {
    name: &'static str,
    fields: Vec<(String, String)>,
    expect: Expect,
}

fn owned(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// The credentials of the subject, as `request` sends them.
const BEARER: &str = "Bearer good.token.value";

/// The fields of a plain `GET` of `path`.
fn request(path: &str) -> Vec<(String, String)> {
    owned(&[
        (":method", "GET"),
        (":scheme", "http"),
        (":authority", HOST),
        (":path", path),
        ("authorization", BEARER),
    ])
}

/// Paths that the pipeline refuses or reads one way only.
const PATHS: &[(&str, &str, Expect)] = &[
    (
        "a plain path",
        "/api/users/1",
        Expect::Relayed("/api/users/1"),
    ),
    (
        "repeated slashes",
        "//api//users///1",
        Expect::Relayed("/api/users/1"),
    ),
    (
        "an encoded tilde",
        "/api/users/%7Euser",
        Expect::Relayed("/api/users/~user"),
    ),
    (
        "a second decode of a letter",
        "/api/%2575sers/1",
        Expect::Status(400),
    ),
    (
        "a second decode of a digit",
        "/api/users/%2531",
        Expect::Status(400),
    ),
    (
        "double-encoded dots",
        "/api/users/%252e%252e",
        Expect::Status(400),
    ),
    ("encoded dots", "/api/users/%2e%2e", Expect::Status(400)),
    ("an encoded slash", "/api/users/a%2Fb", Expect::Status(400)),
    (
        "an encoded backslash",
        "/api/users/a%5Cb",
        Expect::Status(400),
    ),
    ("an encoded NUL", "/api/users/a%00b", Expect::Status(400)),
    ("a dot segment", "/api/users/./1", Expect::Status(400)),
    ("an empty path", "", Expect::Refused),
    (
        "a path without a leading slash",
        "api/users/1",
        Expect::Refused,
    ),
    ("an asterisk", "*", Expect::Refused),
    ("a literal backslash", "/api/users/a\\b", Expect::Refused),
    (
        "a space and a second request line",
        "/api/users/1 HTTP/1.1",
        Expect::Refused,
    ),
    ("a line feed", "/api/users/1\nx", Expect::Refused),
];

fn path_cases() -> Vec<Case> {
    PATHS
        .iter()
        .map(|(name, path, expect)| Case {
            name,
            fields: request(path),
            expect: *expect,
        })
        .collect()
}

/// The fields of a request, as the names and the values they are written with.
type Fields = [(&'static str, &'static str)];

const METHOD: (&str, &str) = (":method", "GET");
const SCHEME: (&str, &str) = (":scheme", "http");
const AUTHORITY: (&str, &str) = (":authority", HOST);
const PATH: (&str, &str) = (":path", "/api/users/1");
const AUTHORIZATION: (&str, &str) = ("authorization", BEARER);

/// Pseudo-header fields that no request may carry, or carry twice, or carry after a regular
/// field, or lack.
const MALFORMED: &[(&str, &Fields)] = &[
    (
        "two paths",
        &[
            METHOD,
            SCHEME,
            AUTHORITY,
            PATH,
            (":path", "/api/users/2"),
            AUTHORIZATION,
        ],
    ),
    (
        "a pseudo-header after a regular field",
        &[METHOD, SCHEME, AUTHORITY, AUTHORIZATION, PATH],
    ),
    (
        "a pseudo-header of a response",
        &[
            METHOD,
            SCHEME,
            AUTHORITY,
            PATH,
            (":status", "200"),
            AUTHORIZATION,
        ],
    ),
    (
        "an unknown pseudo-header",
        &[
            METHOD,
            SCHEME,
            AUTHORITY,
            PATH,
            (":foo", "bar"),
            AUTHORIZATION,
        ],
    ),
    ("no path", &[METHOD, SCHEME, AUTHORITY, AUTHORIZATION]),
    ("no method", &[SCHEME, AUTHORITY, PATH, AUTHORIZATION]),
];

fn pseudo_header_cases() -> Vec<Case> {
    MALFORMED
        .iter()
        .map(|(name, fields)| Case {
            name,
            fields: owned(fields),
            expect: Expect::Refused,
        })
        .collect()
}

/// Regular fields that two readers could read in two ways, added to a plain `GET`.
const EXTRA_FIELDS: &[(&str, &Fields)] = &[
    ("a field name in upper case", &[("X-IAM-Subject", "forged")]),
    ("a claim with underscores", &[("x_iam_subject", "forged")]),
    (
        "a connection-specific field",
        &[
            ("connection", "keep-alive, x-iam-subject"),
            ("keep-alive", "5"),
        ],
    ),
    ("a transfer encoding", &[("transfer-encoding", "chunked")]),
];

/// Hosts and regular fields that two readers could read in two ways.
fn field_cases() -> Vec<Case> {
    let mut mismatched = request("/api/users/1");
    mismatched.push(("host".to_owned(), "evil.test".to_owned()));
    let mut other_authority = request("/api/users/1");
    other_authority.push(("host".to_owned(), HOST.to_owned()));
    other_authority[2].1 = "evil.test".to_owned();
    let extra = EXTRA_FIELDS.iter().map(|(name, fields)| Case {
        name,
        fields: [request("/api/users/1"), owned(fields)].concat(),
        expect: Expect::Safe("/api/users/1"),
    });
    extra
        .chain([
            Case {
                name: "a host field that names another host than the authority",
                fields: mismatched,
                expect: Expect::Status(404),
            },
            Case {
                name: "an authority that names another host than the host field",
                fields: other_authority,
                expect: Expect::Safe("/api/users/1"),
            },
        ])
        .collect()
}

/// A frame of HTTP/2.
#[derive(Debug)]
struct Frame {
    kind: u8,
    flags: u8,
    stream: u32,
    payload: Vec<u8>,
}

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut bytes = vec![length[1], length[2], length[3], kind, flags];
    bytes.extend_from_slice(&stream.to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

/// A header block of literal fields without indexing and without Huffman coding.
fn header_block(fields: &[(String, String)]) -> Vec<u8> {
    let mut block = Vec::new();
    for (name, value) in fields {
        block.push(0x00);
        for text in [name, value] {
            assert!(text.len() < 128, "a field of the corpus is short");
            block.push(u8::try_from(text.len()).unwrap());
            block.extend_from_slice(text.as_bytes());
        }
    }
    block
}

async fn read_frame(stream: &mut TcpStream) -> std::io::Result<Frame> {
    let mut head = [0_u8; 9];
    stream.read_exact(&mut head).await?;
    let length = usize::try_from(u32::from_be_bytes([0, head[0], head[1], head[2]])).unwrap();
    let mut payload = vec![0_u8; length];
    stream.read_exact(&mut payload).await?;
    Ok(Frame {
        kind: head[3],
        flags: head[4],
        stream: u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7FFF_FFFF,
        payload,
    })
}

/// The answer that the first byte of a response header block tells: the fields of HPACK's static
/// table that the status `:status` can take.
fn status_of(block: &[u8]) -> Answer {
    match block.first() {
        Some(0x88) => Answer::Status(200),
        Some(0x8C) => Answer::Status(400),
        Some(0x8D) => Answer::Status(404),
        _ => Answer::Other,
    }
}

/// Reads frames until stream 1 is answered or reset.
async fn answer_of(stream: &mut TcpStream) -> Answer {
    let reading = async {
        loop {
            let Ok(frame) = read_frame(stream).await else {
                return Answer::Reset;
            };
            match frame.kind {
                SETTINGS if frame.flags & ACK == 0 => {
                    drop(stream.write_all(&frame_ack()).await);
                }
                HEADERS if frame.stream == 1 => return status_of(&frame.payload),
                RST_STREAM | GOAWAY => return Answer::Reset,
                _ => {}
            }
        }
    };
    timeout(LIMIT, reading).await.unwrap_or(Answer::Hung)
}

fn frame_ack() -> Vec<u8> {
    frame(SETTINGS, ACK, 0, &[])
}

/// Sends one request with exactly `fields` on stream 1 and reads what comes back.
async fn exchange(address: SocketAddr, fields: &[(String, String)]) -> Answer {
    let mut stream = connect(address).await;
    let mut bytes = PREFACE.to_vec();
    bytes.extend(frame(SETTINGS, 0, 0, &[]));
    bytes.extend(frame(
        HEADERS,
        END_STREAM_AND_HEADERS,
        1,
        &header_block(fields),
    ));
    stream.write_all(&bytes).await.unwrap();
    answer_of(&mut stream).await
}

fn refusal(answer: Answer) -> bool {
    matches!(answer, Answer::Reset | Answer::Status(400 | 404))
}

fn verify(case: &Case, answer: Answer, seen: &[super::Parsed]) {
    let name = case.name;
    match case.expect {
        Expect::Status(status) => {
            assert_eq!(answer, Answer::Status(status), "{name}: the answer");
            assert_eq!(seen.len(), 0, "{name}: requests that reached the upstream");
        }
        Expect::Refused => {
            assert!(refusal(answer), "{name}: the answer was {answer:?}");
            assert_eq!(seen.len(), 0, "{name}: requests that reached the upstream");
        }
        Expect::Safe(_) if seen.is_empty() => {
            assert!(refusal(answer), "{name}: the answer was {answer:?}");
        }
        Expect::Relayed(target) | Expect::Safe(target) => relayed(name, answer, target, seen),
    }
}

fn relayed(name: &str, answer: Answer, target: &str, seen: &[super::Parsed]) {
    assert!(
        matches!(answer, Answer::Status(200) | Answer::Other),
        "{name}: the answer was {answer:?}"
    );
    read_identically(name, &Authorized::get(target), seen);
}

async fn prove_all(rig: &Rig, cases: Vec<Case>) {
    assert_eq!(BEARER, format!("Bearer {GOOD}"));
    for case in cases {
        drop(rig.echo.take());
        let answer = exchange(rig.address, &case.fields).await;
        verify(&case, answer, &rig.echo.take());
    }
}

#[tokio::test]
async fn every_path_of_the_corpus_is_refused_or_read_identically_over_http2() {
    let rig = Rig::rest().await;

    prove_all(&rig, path_cases()).await;

    rig.finish().await;
}

#[tokio::test]
async fn every_malformed_request_of_the_corpus_is_refused_over_http2() {
    let rig = Rig::rest().await;

    prove_all(&rig, pseudo_header_cases()).await;
    prove_all(&rig, field_cases()).await;

    rig.finish().await;
}
