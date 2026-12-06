//! The compose stack of the federated scenarios (Story 6.1 of issue #27): the IAM control plane,
//! the public listener of the gateway with its Hive Router sidecar and the stub subgraph, seeded by
//! `scripts/federation-seed.sh`. Unlike every other scenario, no application runs in this process:
//! each request crosses the network to the stack. Only the feature tagged `@federation` uses it, the
//! default run leaves that tag out, and the job `federation-e2e-tests` selects it with
//! `--tags @federation`.
//!
//! The stack is named by the environment of the run:
//!
//! - `IAM_URL` (default `http://localhost:8081`), the management API of `app`, and `GATEWAY_URL`
//!   (default `http://localhost:8443`), the public listener of `iam-gateway`;
//! - `GATEWAY_NOBYPASS_URL` (default `http://localhost:8445`), the public listener of
//!   `iam-gateway-nobypass` of `docker-compose.federation-e2e.yml`, the same gateway with
//!   `GATEWAY_FEDERATION_BYPASS=false` (Story 8.7), and `FEDERATION_TRUSTED_HOST` (default
//!   `trusted.localhost`), the host of the federated route that accepts only trusted documents
//!   (Story 7.6), sent as the `Host` of a request to `GATEWAY_URL`;
//! - `FEDERATION_STUB_EXEC` (default `docker compose exec -T federation-stub`), the command, split
//!   at spaces, that runs a program in the stub's container from the repository root, as the seed
//!   reads it: neither the stub nor the probe listener of the gateway publishes a port, so the call
//!   counter `GET /calls` and the gateway's `/ping` and `/metrics` are read from inside the compose
//!   network;
//! - the bearer tokens `IAM_ADMIN_TOKEN` (a platform administrator), `FEDERATION_READER_TOKEN` (the
//!   user the seed assigned `iam-platform-admin` and `federation-reader` to, its
//!   `FEDERATION_READER_SUBJECT`), `FEDERATION_REVOCABLE_TOKEN` (a token of the same user in a
//!   session of its own, which a scenario revokes) and `FEDERATION_NO_KEYS_TOKEN` (a subject that
//!   holds none of the stub's keys).
//!
//! No token is ever printed: a failing assertion shows statuses and bodies only.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, Request, header};
use http_body_util::{BodyExt as _, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::Value;

use crate::world::Reply;

/// How long one request to the stack may take.
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);

/// The pause between two federated requests of a step that waits for a refusal.
const RETRY_PAUSE: Duration = Duration::from_millis(250);

/// The probe listener of the gateway inside the compose network (`GATEWAY_PROBE_LISTEN`).
const GATEWAY_PROBE_URL: &str = "http://iam-gateway:9092";

/// The probe listener of the gateway without the router bypass inside the compose network.
const GATEWAY_NOBYPASS_PROBE_URL: &str = "http://iam-gateway-nobypass:9092";

/// The metric that counts the forwarded federated requests by their `path`: `router` or `bypass`.
const FEDERATED_REQUESTS: &str = "iam_gateway_federated_requests_total{";

/// The stub subgraph inside its own container.
const STUB_URL: &str = "http://127.0.0.1:8080";

/// The command that runs a program in the stub's container when `FEDERATION_STUB_EXEC` is unset.
const DEFAULT_STUB_EXEC: &str = "docker compose exec -T federation-stub";

/// The metric whose `hash` label is the sha256 of the supergraph the gateway wrote for its router.
const SUPERGRAPH_INFO: &str = "iam_gateway_supergraph_info{";

/// The program the stub's Python runs to read a URL: it prints the status on the first line and the
/// body after it, also for an error status.
const FETCH: &str = r"import sys, urllib.error, urllib.request
try:
    answer = urllib.request.urlopen(sys.argv[1], timeout=10)
    status, body = answer.status, answer.read()
except urllib.error.HTTPError as error:
    status, body = error.code, error.read()
sys.stdout.write(str(status) + '\n')
sys.stdout.flush()
sys.stdout.buffer.write(body)
";

/// What a scenario against the stack remembers between its steps.
#[derive(Debug, Default)]
pub(crate) struct StackMemory {
    /// The call count of the stub subgraph before the request under test.
    pub(crate) stub_calls: Option<u64>,
    /// The supergraph hash on the gateway's `/metrics` before the change under test.
    pub(crate) supergraph_hash: Option<String>,
    /// The id of the GraphQL specification the scenario uploaded.
    pub(crate) spec_id: Option<String>,
    /// The trusted document the scenario registered.
    pub(crate) trusted_document: Option<String>,
    /// The answer to the trusted document sent inline.
    pub(crate) inline_answer: Option<Reply>,
    /// The forwarded federated requests of the gateways with and without the router bypass before
    /// the request under test.
    pub(crate) federated_requests: Option<(FederatedRequests, FederatedRequests)>,
    /// The answers of the gateways with and without the router bypass to the same request.
    pub(crate) bypass_answers: Option<(Reply, Reply)>,
}

/// A gateway of the stack.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StackGateway {
    /// `iam-gateway`, which sends an operation one subgraph answers alone past the router.
    WithBypass,
    /// `iam-gateway-nobypass`, which sends every federated operation to its router.
    WithoutBypass,
}

impl StackGateway {
    fn url(self) -> String {
        match self {
            Self::WithBypass => gateway_url(),
            Self::WithoutBypass => variable("GATEWAY_NOBYPASS_URL")
                .unwrap_or_else(|| "http://localhost:8445".to_owned()),
        }
    }

    const fn probe_url(self) -> &'static str {
        match self {
            Self::WithBypass => GATEWAY_PROBE_URL,
            Self::WithoutBypass => GATEWAY_NOBYPASS_PROBE_URL,
        }
    }
}

/// The forwarded federated requests a gateway counted, by the path they took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FederatedRequests {
    /// Requests sent to the router.
    pub(crate) router: u64,
    /// Requests sent past the router to the subgraph that answers them alone.
    pub(crate) bypass: u64,
}

/// Who sends a request to the stack.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Caller {
    /// The platform administrator of `IAM_ADMIN_TOKEN`.
    Administrator,
    /// The federation reader of `FEDERATION_READER_TOKEN`.
    Reader,
    /// The federation reader in the session of `FEDERATION_REVOCABLE_TOKEN`.
    Revocable,
    /// The subject of `FEDERATION_NO_KEYS_TOKEN`, without the stub's keys.
    WithoutStubKeys,
    /// A client that sends no `Authorization` header.
    Anonymous,
}

impl Caller {
    /// The environment variable that holds the caller's token; none for an anonymous client.
    const fn variable(self) -> Option<&'static str> {
        match self {
            Self::Administrator => Some("IAM_ADMIN_TOKEN"),
            Self::Reader => Some("FEDERATION_READER_TOKEN"),
            Self::Revocable => Some("FEDERATION_REVOCABLE_TOKEN"),
            Self::WithoutStubKeys => Some("FEDERATION_NO_KEYS_TOKEN"),
            Self::Anonymous => None,
        }
    }

    /// The caller's bearer token.
    fn token(self) -> Option<String> {
        self.variable().map(required)
    }
}

/// The value of an environment variable of the run, when it is set and not blank.
#[expect(
    clippy::disallowed_methods,
    reason = "the stack of the federated scenarios is named by the environment of the run"
)]
fn variable(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// The value of a variable the federated scenarios cannot run without; the value is never shown.
fn required(name: &str) -> String {
    variable(name).unwrap_or_else(|| {
        panic!("{name} is not set: the @federation scenarios run against a seeded compose stack")
    })
}

fn iam_url() -> String {
    variable("IAM_URL").unwrap_or_else(|| "http://localhost:8081".to_owned())
}

fn gateway_url() -> String {
    variable("GATEWAY_URL").unwrap_or_else(|| "http://localhost:8443".to_owned())
}

fn trusted_host() -> String {
    variable("FEDERATION_TRUSTED_HOST").unwrap_or_else(|| "trusted.localhost".to_owned())
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Sends one request over HTTP/1.1 and collects the answer.
async fn send(method: Method, url: &str, caller: Caller, body: Option<&str>) -> Reply {
    send_to_host(method, url, None, caller, body).await
}

/// Sends one request over HTTP/1.1, with `host` as its `Host` header when given, and collects the
/// answer.
async fn send_to_host(
    method: Method,
    url: &str,
    host: Option<&str>,
    caller: Caller,
    body: Option<&str>,
) -> Reply {
    let client = Client::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let mut request = Request::builder().method(method).uri(url);
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    if let Some(token) = caller.token() {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if body.is_some() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let request = request
        .body(Full::new(Bytes::from(body.unwrap_or_default().to_owned())))
        .expect("a valid request");
    let response = tokio::time::timeout(REQUEST_DEADLINE, client.request(request))
        .await
        .unwrap_or_else(|_| panic!("{url} did not answer within {REQUEST_DEADLINE:?}"))
        .unwrap_or_else(|error| panic!("{url} could not be reached: {error}"));
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body of the answer")
        .to_bytes();
    Reply {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// Where a federated request of a scenario goes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FederatedRoute {
    /// `POST /graphql` of the seeded host on `gateway`.
    Plain(StackGateway),
    /// `POST /graphql` of the host that accepts only trusted documents, on the gateway with the
    /// router bypass.
    TrustedOnly,
}

/// `POST /graphql` with `body` on the public listener of the gateway with the router bypass.
pub(crate) async fn post_federated(caller: Caller, body: &str) -> Reply {
    post_federated_to(
        FederatedRoute::Plain(StackGateway::WithBypass),
        caller,
        body,
    )
    .await
}

/// `POST /graphql` with `body` on `route`.
pub(crate) async fn post_federated_to(route: FederatedRoute, caller: Caller, body: &str) -> Reply {
    let (gateway, host) = match route {
        FederatedRoute::Plain(gateway) => (gateway, None),
        FederatedRoute::TrustedOnly => (StackGateway::WithBypass, Some(trusted_host())),
    };
    send_to_host(
        Method::POST,
        &format!("{}/graphql", gateway.url()),
        host.as_deref(),
        caller,
        Some(body),
    )
    .await
}

/// Sends federated requests to `route` until one answers `status` or `deadline` has passed, and
/// returns the last answer: a policy change, such as a revocation or a new trusted document,
/// reaches the gateway through the state topic.
pub(crate) async fn post_federated_until(
    route: FederatedRoute,
    caller: Caller,
    body: &str,
    status: u16,
    deadline: Duration,
) -> Reply {
    let end = tokio::time::Instant::now()
        .checked_add(deadline)
        .expect("the deadline is representable");
    loop {
        let reply = post_federated_to(route, caller, body).await;
        if reply.status == status || tokio::time::Instant::now() >= end {
            return reply;
        }
        tokio::time::sleep(RETRY_PAUSE).await;
    }
}

/// The lower-case hexadecimal sha256 of `document`, the hash of a trusted document.
pub(crate) fn sha256_hex(document: &str) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, document.as_bytes())
        .as_ref()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            write!(hex, "{byte:02x}").expect("a String takes every write");
            hex
        })
}

/// A request to the management API of IAM.
pub(crate) async fn iam(method: Method, path: &str, caller: Caller, body: Option<&str>) -> Reply {
    send(method, &format!("{}{path}", iam_url()), caller, body).await
}

/// The user and the session of `FEDERATION_REVOCABLE_TOKEN`, read from its claims.
pub(crate) fn revocable_session() -> (String, String) {
    let token = required("FEDERATION_REVOCABLE_TOKEN");
    let claims = jsonwebtoken::dangerous::insecure_decode::<Value>(token)
        .expect("FEDERATION_REVOCABLE_TOKEN is a JWT")
        .claims;
    let claim = |name: &str| {
        claims
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("FEDERATION_REVOCABLE_TOKEN carries no `{name}` claim"))
            .to_owned()
    };
    (claim("sub"), claim("sid"))
}

/// `GET url` from inside the stub's container, through `FEDERATION_STUB_EXEC`.
async fn read_in_stack(url: &str) -> Reply {
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || read_in_stub_container(&url))
        .await
        .expect("the command ran")
}

fn read_in_stub_container(url: &str) -> Reply {
    let command = variable("FEDERATION_STUB_EXEC").unwrap_or_else(|| DEFAULT_STUB_EXEC.to_owned());
    let mut words = command.split_whitespace();
    let program = words.next().expect("FEDERATION_STUB_EXEC names a program");
    let output = Command::new(program)
        .args(words)
        .args(["python", "-c", FETCH, url])
        .current_dir(repository_root())
        .output()
        .unwrap_or_else(|error| panic!("`{command}` could not start: {error}"));
    assert!(
        output.status.success(),
        "`{command}` could not read {url}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let (status, body) = text.split_once('\n').expect("a status line");
    Reply {
        status: status.trim().parse().expect("a status code"),
        headers: HeaderMap::new(),
        body: body.to_owned(),
    }
}

/// The forwarded federated requests on the `/metrics` of `gateway`, by path; a path the gateway has
/// not counted yet is zero.
pub(crate) async fn federated_requests(gateway: StackGateway) -> FederatedRequests {
    let reply = read_in_stack(&format!("{}/metrics", gateway.probe_url())).await;
    assert_eq!(reply.status, 200, "GET /metrics of {gateway:?}");
    let mut counted = FederatedRequests::default();
    for (labels, value) in reply
        .body
        .lines()
        .filter_map(|line| line.strip_prefix(FEDERATED_REQUESTS)?.rsplit_once("} "))
    {
        let value = value
            .trim()
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("{FEDERATED_REQUESTS}{labels}}} is not a count: {value}"));
        if labels.contains("path=\"router\"") {
            counted.router = value;
        } else if labels.contains("path=\"bypass\"") {
            counted.bypass = value;
        }
    }
    counted
}

/// `GET /ping` on the probe listener of the gateway.
pub(crate) async fn gateway_ping() -> Reply {
    read_in_stack(&format!("{GATEWAY_PROBE_URL}/ping")).await
}

/// The number of requests the stub subgraph received on `POST /graphql` since it started.
pub(crate) async fn stub_calls() -> u64 {
    let reply = read_in_stack(&format!("{STUB_URL}/calls")).await;
    assert_eq!(reply.status, 200, "GET /calls of the stub: {}", reply.body);
    reply
        .json()
        .get("calls")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("GET /calls of the stub answered {}", reply.body))
}

/// The `hash` label of `iam_gateway_supergraph_info` on the gateway's `/metrics`.
pub(crate) async fn supergraph_hash() -> String {
    let reply = read_in_stack(&format!("{GATEWAY_PROBE_URL}/metrics")).await;
    assert_eq!(reply.status, 200, "GET /metrics of the gateway");
    reply
        .body
        .lines()
        .filter_map(|line| line.strip_prefix(SUPERGRAPH_INFO))
        .find_map(|labels| {
            let (labels, value) = labels.rsplit_once("} ")?;
            let (_, rest) = labels.split_once("hash=\"")?;
            let hash = rest.split_once('"').map(|(hash, _)| hash.to_owned())?;
            (value.trim().parse::<f64>().ok()? > 0.0).then_some(hash)
        })
        .expect("the gateway exposes iam_gateway_supergraph_info with a hash: is the stack seeded?")
}
