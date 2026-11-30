//! The smuggling and parser-differential corpus of the public listener (Story 16.4, NFR-21,
//! NFR-40) over real loopback sockets: the production pipeline with the production forwarder and
//! the connection loop of the edge, in front of an echo upstream that reports exactly what it
//! parsed. Every case of the corpus is either refused by the gateway with its documented status,
//! or read identically by both sides: the upstream parsed the method, the path, the headers and
//! the body that the gateway authorized, and nothing else.
//!
//! The corpus is data: a case holds the bytes a client writes and what must follow. A new
//! trick belongs in the list of its family, not in a new test.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::response::{IntoResponse as _, Response};
use http_body_util::{BodyExt as _, Collected};
use iam_application::ParseBudgetSettings;
use service::bootstrap::gateway::edge::{Edge, EdgeLimits};
use service::bootstrap::gateway::shedding::{ConnectionSignals, serve_with_edge};
use test_support::seed::TestRng;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::graphql::router_over;
use super::proxy::{forwarder_to, proxy_over};
use super::{USER, snapshot};

mod graphql_requests;
mod http2;
mod rest;

const LIMIT: Duration = Duration::from_secs(10);

/// What the echo upstream parsed of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// What the gateway authorized, and the upstream must therefore have read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Authorized {
    method: &'static str,
    target: String,
    body: Vec<u8>,
}

impl Authorized {
    fn get(target: &str) -> Self {
        Self::with_body("GET", target, "")
    }

    fn post(target: &str, body: &str) -> Self {
        Self::with_body("POST", target, body)
    }

    fn with_body(method: &'static str, target: &str, body: &str) -> Self {
        Self {
            method,
            target: target.to_owned(),
            body: body.as_bytes().to_vec(),
        }
    }
}

/// What must follow the bytes of a case.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Expect {
    /// The gateway answers with the status and the upstream reads nothing.
    Refused(u16),
    /// The gateway relays the request and the upstream read exactly what was authorized.
    Relayed(Authorized),
    /// The request is refused with the status, or relayed and read identically: which of the two
    /// happens is the choice of the HTTP library that reads the bytes, and both are safe.
    Either(u16, Authorized),
    /// The first request is relayed; the bytes after it are a second request that is refused on
    /// its own, so the upstream reads the first request only.
    Pipelined(Authorized, u16),
}

/// The bytes a client writes and what must follow.
#[derive(Debug)]
struct Case {
    name: String,
    wire: Vec<u8>,
    expect: Expect,
}

impl Case {
    fn new(name: &str, wire: Vec<u8>, expect: Expect) -> Self {
        Self {
            name: name.to_owned(),
            wire,
            expect,
        }
    }
}

/// The requests that the echo upstream parsed.
#[derive(Debug, Default)]
struct Echo {
    seen: Mutex<Vec<Parsed>>,
}

impl Echo {
    fn take(&self) -> Vec<Parsed> {
        std::mem::take(&mut *self.seen.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Records everything the upstream parsed of the request, whatever its path.
async fn answer(State(echo): State<Arc<Echo>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = body
        .collect()
        .await
        .map(Collected::to_bytes)
        .unwrap_or_default();
    let parsed = Parsed {
        method: parts.method.to_string(),
        target: parts
            .uri
            .path_and_query()
            .map_or_else(|| parts.uri.path().to_owned(), ToString::to_string),
        headers: parts
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: body.to_vec(),
    };
    echo.seen
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(parsed);
    "echo".into_response()
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves on a free loopback port"
)]
async fn bound() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test connects to its own gateway on loopback"
)]
async fn connect(address: SocketAddr) -> TcpStream {
    TcpStream::connect(address).await.unwrap()
}

/// Writes `bytes` and reads until the gateway closes the connection.
async fn exchange(address: SocketAddr, bytes: &[u8]) -> String {
    let mut stream = connect(address).await;
    stream.write_all(bytes).await.unwrap();
    let mut text = Vec::new();
    // A refused connection may end with a reset rather than an orderly close.
    timeout(LIMIT, stream.read_to_end(&mut text))
        .await
        .unwrap()
        .unwrap_or_default();
    String::from_utf8_lossy(&text).into_owned()
}

/// The status of every response in `answer`, in order. A response whose body has no line end is
/// followed by the status line of the next one on the same line, so the status lines are found by
/// their text and not by line.
fn statuses(answer: &str) -> Vec<u16> {
    answer
        .split("HTTP/1.1 ")
        .skip(1)
        .filter_map(|rest| rest.get(..3))
        .filter_map(|code| code.parse().ok())
        .collect()
}

/// A running gateway: its address, the echo upstream behind it and the stop flag.
struct Rig {
    address: SocketAddr,
    echo: Arc<Echo>,
    stop: watch::Sender<bool>,
    server: JoinHandle<io::Result<()>>,
}

impl Rig {
    /// The gateway over the REST routes of the pipeline tests.
    async fn rest() -> Self {
        Self::start(|upstream| {
            let mut rng = TestRng::from_env();
            proxy_over(upstream, snapshot(&mut rng, true)).0
        })
        .await
    }

    /// The gateway over the GraphQL routes, where the subject may run every operation.
    async fn graphql() -> Self {
        Self::start(|upstream| {
            router_over(
                &["gql:orders:*"],
                forwarder_to(upstream),
                ParseBudgetSettings::default(),
                None,
            )
        })
        .await
    }

    async fn start(router_of: impl FnOnce(SocketAddr) -> Router) -> Self {
        let echo = Arc::new(Echo::default());
        let upstream = bound().await;
        let upstream_address = upstream.local_addr().unwrap();
        let app = Router::new().fallback(answer).with_state(Arc::clone(&echo));
        drop(tokio::spawn(
            async move { axum::serve(upstream, app).await },
        ));
        let listener = bound().await;
        let address = listener.local_addr().unwrap();
        let (stop, stopping) = watch::channel(false);
        let server = tokio::spawn(serve_with_edge(
            listener,
            router_of(upstream_address),
            ConnectionSignals::new(stopping, None),
            Edge::new(EdgeLimits::default(), false, None),
        ));
        Self {
            address,
            echo,
            stop,
            server,
        }
    }

    async fn finish(self) {
        self.stop.send_replace(true);
        timeout(LIMIT, self.server).await.unwrap().unwrap().unwrap();
    }

    /// Sends every case on a connection of its own and checks what followed.
    async fn prove_all(&self, cases: Vec<Case>) {
        for case in cases {
            self.prove(&case).await;
        }
    }

    async fn prove(&self, case: &Case) {
        drop(self.echo.take());
        let answer = exchange(self.address, &case.wire).await;
        verify(case, &statuses(&answer), &self.echo.take());
    }
}

fn verify(case: &Case, statuses: &[u16], seen: &[Parsed]) {
    let name = case.name.as_str();
    match &case.expect {
        Expect::Refused(status) => refused(name, *status, statuses, seen),
        Expect::Relayed(authorized) => relayed(name, authorized, statuses, seen),
        Expect::Either(status, authorized) => {
            if seen.is_empty() {
                refused(name, *status, statuses, seen);
            } else {
                relayed(name, authorized, statuses, seen);
            }
        }
        Expect::Pipelined(authorized, status) => {
            assert_eq!(statuses, [200, *status], "{name}: the two answers");
            read_identically(name, authorized, seen);
        }
    }
}

fn refused(name: &str, status: u16, statuses: &[u16], seen: &[Parsed]) {
    assert_eq!(statuses.first(), Some(&status), "{name}: the answer");
    assert_eq!(seen.len(), 0, "{name}: requests that reached the upstream");
}

fn relayed(name: &str, authorized: &Authorized, statuses: &[u16], seen: &[Parsed]) {
    assert_eq!(statuses.first(), Some(&200), "{name}: the answer");
    read_identically(name, authorized, seen);
}

/// The upstream parsed one request, and it is the one the gateway authorized.
fn read_identically(name: &str, authorized: &Authorized, seen: &[Parsed]) {
    assert_eq!(seen.len(), 1, "{name}: requests the upstream read");
    let parsed = &seen[0];
    assert_eq!(parsed.method, authorized.method, "{name}: the method");
    assert_eq!(parsed.target, authorized.target, "{name}: the path");
    assert_eq!(parsed.body, authorized.body, "{name}: the body");
    read_headers_identically(name, &parsed.headers);
}

/// The values of the headers of `headers` that are called `wanted`.
fn values<'headers>(headers: &'headers [(String, String)], wanted: &str) -> Vec<&'headers str> {
    headers
        .iter()
        .filter(|(name, _)| name == wanted)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// What the upstream may read of the headers: the identity is the one the gateway decided, no
/// claim of the client survives under any spelling, and the body has one framing.
fn read_headers_identically(name: &str, headers: &[(String, String)]) {
    assert_eq!(
        values(headers, "x-iam-subject"),
        [USER],
        "{name}: the subject header"
    );
    assert_eq!(values(headers, "forwarded").len(), 0, "{name}: forwarded");
    assert_eq!(values(headers, "x-forwarded-host").len(), 0, "{name}");
    for (header, value) in headers {
        let folded = header.replace('_', "-");
        let claim = folded.starts_with("x-iam-") || folded.starts_with("x-forwarded-");
        assert!(
            header == &folded || !claim,
            "{name}: the claim {header} reached the upstream"
        );
        assert!(
            value != "forged" && !value.contains("6.6.6.6"),
            "{name}: the forged value of {header} reached the upstream"
        );
    }
    let framed = !values(headers, "content-length").is_empty();
    let chunked = !values(headers, "transfer-encoding").is_empty();
    assert!(
        !(framed && chunked),
        "{name}: two framings reached the upstream"
    );
    assert!(values(headers, "content-length").len() <= 1, "{name}");
}
