//! The malformed-frame corpus of GraphQL over WebSocket (Story 16.4, NFR-21): on both
//! subprotocols, a frame that is no valid message closes the socket with 4400, and nothing of it
//! reaches the upstream; an operation whose payload breaks the envelope rules is answered for its
//! id and never forwarded.

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

use super::{BOUND, HOST, Harness, LEGACY, QUIET, TRANSPORT, error_code, read_head, wait_for};

/// Frames that are no message of either protocol.
const MALFORMED: &[(&str, &str)] = &[
    ("text that is no JSON", "this is not json"),
    ("an empty object", "{}"),
    ("an array", "[]"),
    ("a string", "\"ping\""),
    ("a number", "1"),
    ("null", "null"),
    ("a type that is no string", r#"{"type":1}"#),
    ("an unknown type", r#"{"type":"nope"}"#),
    ("a type in upper case", r#"{"type":"PING"}"#),
    ("a type given twice", r#"{"type":"ping","type":"complete"}"#),
    ("an id given twice", r#"{"id":"1","id":"2","type":"ping"}"#),
    (
        "a payload given twice",
        r#"{"type":"ping","payload":{},"payload":{}}"#,
    ),
    (
        "two messages in a frame",
        r#"{"type":"ping"}{"type":"ping"}"#,
    ),
    ("a byte order mark", "\u{feff}{\"type\":\"ping\"}"),
    (
        "an initialisation with a payload that is an array",
        r#"{"type":"connection_init","payload":[1]}"#,
    ),
    (
        "an initialisation with a payload that is a string",
        r#"{"type":"connection_init","payload":"x"}"#,
    ),
];

/// The type of the message that starts an operation and the type of the one that ends it.
fn kinds(protocol: &str) -> (&'static str, &'static str) {
    if protocol == TRANSPORT {
        ("subscribe", "complete")
    } else {
        ("start", "stop")
    }
}

/// The malformed frames of `protocol`: the shared ones, the operations that lack a valid id, the
/// messages of the other protocol, and the frames above 64 KiB.
fn malformed_frames(protocol: &str) -> Vec<(String, String)> {
    let mut frames: Vec<(String, String)> = MALFORMED
        .iter()
        .map(|(name, frame)| ((*name).to_owned(), (*frame).to_owned()))
        .collect();
    frames.extend(operation_frames(protocol));
    frames.extend(oversized_frames(protocol));
    if protocol == TRANSPORT {
        frames.push((
            "a termination, which only the legacy protocol knows".to_owned(),
            r#"{"type":"connection_terminate"}"#.to_owned(),
        ));
    }
    frames
}

/// Operations and ends that lack a valid id, and the messages of the other protocol.
fn operation_frames(protocol: &str) -> Vec<(String, String)> {
    let (start, stop) = kinds(protocol);
    let (other_start, other_stop) = kinds(if protocol == TRANSPORT {
        LEGACY
    } else {
        TRANSPORT
    });
    let payload = r#"{"query":"subscription { orderUpdated }"}"#;
    [
        (
            "an operation without an id",
            format!(r#"{{"type":"{start}","payload":{payload}}}"#),
        ),
        (
            "an operation with an empty id",
            format!(r#"{{"id":"","type":"{start}","payload":{payload}}}"#),
        ),
        (
            "an operation with a numeric id",
            format!(r#"{{"id":1,"type":"{start}","payload":{payload}}}"#),
        ),
        (
            "an operation with a null id",
            format!(r#"{{"id":null,"type":"{start}","payload":{payload}}}"#),
        ),
        ("an end without an id", format!(r#"{{"type":"{stop}"}}"#)),
        (
            "an end with an empty id",
            format!(r#"{{"id":"","type":"{stop}"}}"#),
        ),
        (
            "the start of the other protocol",
            format!(r#"{{"id":"1","type":"{other_start}","payload":{payload}}}"#),
        ),
        (
            "the end of the other protocol",
            format!(r#"{{"id":"1","type":"{other_stop}"}}"#),
        ),
    ]
    .map(|(name, frame)| (name.to_owned(), frame))
    .to_vec()
}

/// Messages above 64 KiB, and an operation whose payload alone is above it.
fn oversized_frames(protocol: &str) -> Vec<(String, String)> {
    let (start, _stop) = kinds(protocol);
    let large = "a".repeat(70 * 1024);
    let operation = format!(r#"{{"id":"1","type":"{start}","payload":{{"query":"{large}"}}}}"#);
    vec![
        ("a message above 64 KiB".to_owned(), large),
        ("an operation above 64 KiB".to_owned(), operation),
    ]
}

#[tokio::test]
async fn a_malformed_frame_before_the_initialisation_closes_with_4400_on_both_protocols() {
    for protocol in [TRANSPORT, LEGACY] {
        let harness = Harness::start(BOUND).await;
        for (name, frame) in malformed_frames(protocol) {
            let mut socket = harness.socket(protocol, Some("erin")).await;

            socket.send_text(frame).await;

            assert_eq!(socket.closed_with().await, 4400, "{protocol}: {name}");
        }
        assert_eq!(harness.seen.connections(), 0, "{protocol}");
    }
}

#[tokio::test]
async fn a_malformed_frame_after_the_acknowledgement_closes_with_4400_and_reaches_no_upstream() {
    for protocol in [TRANSPORT, LEGACY] {
        let harness = Harness::start(BOUND).await;
        let cases = malformed_frames(protocol).len();
        for (name, frame) in malformed_frames(protocol) {
            let mut socket = harness.acknowledged(protocol, "erin").await;

            socket.send_text(frame).await;

            assert_eq!(socket.closed_with().await, 4400, "{protocol}: {name}");
            wait_for(|| harness.streams.registry().is_empty()).await;
        }
        sleep(QUIET).await;
        let messages = harness.seen.messages();
        assert_eq!(
            messages.len(),
            cases,
            "{protocol}: messages the upstream read"
        );
        assert!(
            messages
                .iter()
                .all(|message| message["type"] == "connection_init"),
            "{protocol}: only the initialisations reach the upstream"
        );
    }
}

/// Payloads of an operation that break the envelope rules of Story 10.8.
const REFUSED_PAYLOADS: &[(&str, &str)] = &[
    (
        "two query members",
        r#"{"query":"subscription { orderUpdated }","query":"subscription { paymentUpdated }"}"#,
    ),
    (
        "two query members, one with an escaped name",
        r#"{"query":"subscription { orderUpdated }","\u0071uery":"subscription { paymentUpdated }"}"#,
    ),
    (
        "only a persisted-query hash",
        r#"{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"ab"}}}"#,
    ),
    (
        "a document and a persisted-query hash",
        r#"{"query":"subscription { orderUpdated }","extensions":{"persistedQuery":{"sha256Hash":"ab"}}}"#,
    ),
    ("a document id", r#"{"documentId":"abc"}"#),
    ("a query id", r#"{"queryId":"abc"}"#),
    (
        "a document and a document id",
        r#"{"query":"subscription { orderUpdated }","documentId":"abc"}"#,
    ),
    ("an empty query", r#"{"query":""}"#),
    ("no query", "{}"),
    ("a null query", r#"{"query":null}"#),
    (
        "a query that is an array",
        r#"{"query":["subscription { orderUpdated }"]}"#,
    ),
    (
        "an unknown member",
        r#"{"query":"subscription { orderUpdated }","debug":true}"#,
    ),
    (
        "variables that are an array",
        r#"{"query":"subscription { orderUpdated }","variables":[]}"#,
    ),
    ("a payload that is null", "null"),
    (
        "a payload that is a string",
        r#""subscription { orderUpdated }""#,
    ),
    ("a payload that is an array", "[]"),
];

#[tokio::test]
async fn an_operation_that_breaks_the_envelope_rules_is_answered_for_its_id_and_never_forwarded() {
    for protocol in [TRANSPORT, LEGACY] {
        let harness = Harness::start(BOUND).await;
        let mut socket = harness.acknowledged(protocol, "erin").await;
        let (start, _stop) = kinds(protocol);

        for (index, (name, payload)) in REFUSED_PAYLOADS.iter().enumerate() {
            let id = format!("op-{index}");
            socket
                .send_text(format!(
                    r#"{{"id":"{id}","type":"{start}","payload":{payload}}}"#
                ))
                .await;

            let error = socket.next_text().await;

            assert_eq!(error["type"], "error", "{protocol}: {name}");
            assert_eq!(error["id"], id.as_str(), "{protocol}: {name}");
            assert_eq!(error_code(&error), "BAD_REQUEST", "{protocol}: {name}");
        }

        if protocol == TRANSPORT {
            socket.still_open().await;
        }
        sleep(QUIET).await;
        assert_eq!(
            harness.seen.of_type(start),
            Vec::<Value>::new(),
            "{protocol}"
        );
    }
}

/// Frames of the WebSocket layer that no client library writes: the header bytes of a masked
/// frame whose mask is zero, so the payload is what it shows.
const RAW_FRAMES: &[(&str, &[u8])] = &[
    ("an unmasked frame", &[0x81, 0x02, b'{', b'}']),
    (
        "a frame with a reserved bit",
        &[0xC1, 0x82, 0, 0, 0, 0, b'{', b'}'],
    ),
    ("a frame with a reserved opcode", &[0x83, 0x80, 0, 0, 0, 0]),
    ("a fragmented ping", &[0x09, 0x80, 0, 0, 0, 0]),
    (
        "a frame that declares 1 MiB",
        &[0x81, 0xFF, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0],
    ),
];

/// A connection upgraded to `protocol` on `/graphql` that has sent nothing yet.
#[expect(
    clippy::disallowed_methods,
    reason = "an integration test connects to the gateway it started on loopback"
)]
async fn upgraded(harness: &Harness, protocol: &str) -> TcpStream {
    let mut stream = TcpStream::connect(harness.address).await.unwrap();
    let request = format!(
        "GET /graphql HTTP/1.1\r\nhost: {HOST}\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\nsec-websocket-protocol: {protocol}\r\nauthorization: Bearer erin.token.value\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let head = read_head(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    stream
}

/// The code of the close frame that the gateway sends, when it sends one.
async fn close_code(stream: &mut TcpStream) -> Option<u16> {
    let reading = async {
        loop {
            let mut head = [0_u8; 2];
            stream.read_exact(&mut head).await.ok()?;
            let mut payload = vec![0_u8; usize::from(head[1] & 0x7F)];
            stream.read_exact(&mut payload).await.ok()?;
            if head[0] & 0x0F == 0x8 {
                return payload
                    .get(..2)
                    .map(|code| u16::from_be_bytes([code[0], code[1]]));
            }
        }
    };
    timeout(BOUND, reading).await.ok().flatten()
}

#[tokio::test]
async fn a_frame_that_breaks_the_websocket_layer_ends_the_socket_and_reaches_no_upstream() {
    let harness = Harness::start(BOUND).await;
    for protocol in [TRANSPORT, LEGACY] {
        for (name, frame) in RAW_FRAMES {
            let mut stream = upgraded(&harness, protocol).await;

            stream.write_all(frame).await.unwrap();

            // The gateway closes with its own code, or the library of frames closes first with
            // the code of a protocol error; either way the socket ends and nothing is forwarded.
            let code = close_code(&mut stream).await;
            assert!(
                matches!(code, Some(4400 | 1002)),
                "{protocol}: {name}: closed with {code:?}"
            );
        }
    }
    assert_eq!(harness.seen.connections(), 0);
}

#[tokio::test]
async fn malformed_frames_do_not_disturb_a_socket_that_is_open_beside_them() {
    let harness = Harness::start(BOUND).await;
    let mut bystander = harness.acknowledged(TRANSPORT, "gwen").await;

    for (name, frame) in malformed_frames(TRANSPORT) {
        let mut socket = harness.socket(TRANSPORT, Some("erin")).await;
        socket.send_text(frame).await;
        assert_eq!(socket.closed_with().await, 4400, "{name}");
    }

    bystander.still_open().await;
}
