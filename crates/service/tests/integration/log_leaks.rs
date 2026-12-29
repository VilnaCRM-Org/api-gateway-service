//! Nothing a client sends and no credential of the service reaches the log of the real binary, and
//! every failure says what was done, with which dependency and why it failed.
//!
//! Every value that must stay out of the log is a marker of `log_markers`. The tests drive success,
//! refusals of the client, failures of the dependencies and the commands. What needs a policy
//! snapshot (an upstream or Valkey that is away, a panic) runs in process with the same subscriber,
//! in `gateway_pipeline/leaks.rs` and `gateway_rate_limit/faults.rs`.

use std::io::{self, BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use axum::body::Body;
use axum::http::Request;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use service::telemetry;
use sqlx::PgPool;

use crate::log_markers::{Marker, failures, leaks, unclear};
use crate::support::{
    Finished, Scratch, Server, database_url, gateway, json_lines, request_on, serve, stack_with,
    stderr, stdout,
};

const E_MAIL: &str = "zephyrine.o'quill+7f3a@marker-mail.example";
const NAME: &str = "Zephyrine Quillfeather-7f3a";
const PHONE: &str = "+380671234987";
const PASSWORD: &str = "Tr0ub4dor-7f3a-marker";
/// A token of made-up parts. It is put together here, so that no file holds a whole token.
static BEARER: LazyLock<String> = LazyLock::new(|| {
    [
        r#"{"alg":"EdDSA"}"#,
        r#"{"sub":"7f3a-marker"}"#,
        "signature-7f3a",
    ]
    .map(|part| URL_SAFE_NO_PAD.encode(part))
    .join(".")
});
const COOKIE: &str = "s%3A7f3amarkersessionid.Q0xyZr";
const USER_AGENT: &str = "MarkerBrowser/7f3a (X11; Linux x86_64) Marker/1.0";
const QUERY: &str = "7f3a-marker-query-value";
const ADDRESS: &str = "198.51.100.173";
const DATABASE_PASSWORD: &str = "db-7f3a-marker-pass";
const BROKER_PASSWORD: &str = "broker-7f3a-marker-pass";
pub(crate) const CACHE_PASSWORD: &str = "cache-7f3a-marker-pass";

fn markers() -> [Marker; 12] {
    [
        Marker("e-mail", E_MAIL),
        Marker("name", NAME),
        Marker("phone number", PHONE),
        Marker("password", PASSWORD),
        Marker("bearer token", BEARER.as_str()),
        Marker("cookie", COOKIE),
        Marker("user agent", USER_AGENT),
        Marker("query value", QUERY),
        Marker("client address", ADDRESS),
        Marker("database password", DATABASE_PASSWORD),
        Marker("broker password", BROKER_PASSWORD),
        Marker("cache password", CACHE_PASSWORD),
    ]
}

const RESOURCES: &str = "/api/example_api_resources";

/// Fails with one sentence per leak and per failure that says too little.
///
/// The records of the access log share the output and have a form of their own (ADR 0038).
pub(crate) fn assert_safe_and_clear(lines: &[Value]) {
    assert!(!lines.is_empty(), "nothing was logged");
    assert_eq!(leaks(&markers(), lines), Vec::<String>::new());
    let mut entries = lines.to_vec();
    entries.retain(|line| line["audit_event"].is_null() && line["kind"] != "record");
    assert_eq!(unclear(&entries), Vec::<String>::new());
}

/// Fails when no failure of `lines` has the operation (or one that starts with it), the dependency
/// and the kind.
pub(crate) fn assert_failed(lines: &[Value], expected: (&str, &str, &str)) {
    let found = failures(lines);
    let (operation, dependency, kind) = expected;
    assert!(
        found.iter().any(|failure| failure.0.starts_with(operation)
            && (failure.1, failure.2) == (dependency, kind)),
        "{expected:?} is not in {found:?}"
    );
}

/// The log of the test process, written by the subscriber of the service.
#[derive(Debug, Clone, Default)]
pub(crate) struct OwnLog(Arc<Mutex<Vec<u8>>>);

impl OwnLog {
    /// Installs the subscriber of the service for the rest of the test process.
    pub(crate) fn install() -> Self {
        let log = Self::default();
        let sink = log.clone();
        let show = std::panic::take_hook();
        telemetry::init("info", move || sink.clone()).unwrap();
        // A failed assertion is a panic too: it goes to the log like every panic, and to the report
        // of the test.
        let write = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            write(panic);
            show(panic);
        }));
        log
    }

    pub(crate) fn lines(&self) -> Vec<Value> {
        let written = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        json_lines(&String::from_utf8(written.clone()).unwrap())
    }
}

impl io::Write for OwnLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `GET path` with a marker in the query and in every header that names a person or a client;
/// `token` signs it in.
pub(crate) fn personal_request(host: &str, path: &str, token: &str) -> Request<Body> {
    Request::get(format!("{path}?email={QUERY}&password={PASSWORD}"))
        .header("host", host)
        .header("authorization", format!("Bearer {token}"))
        .header("cookie", format!("session={COOKIE}"))
        .header("user-agent", USER_AGENT)
        .header("x-forwarded-for", ADDRESS)
        .header("referer", format!("https://marker.example/?q={QUERY}"))
        .body(Body::empty())
        .unwrap()
}

/// The lines of a server that ended well and wrote nothing beside its log.
fn ended(finished: Finished) -> Vec<Value> {
    assert_eq!(finished.code, Some(0));
    assert_eq!(finished.stderr, "");
    finished.lines
}

/// Sends one request with a marker in every header that names a person or a credential.
fn send_to(port: u16, method: &str, path: &str, body: &str) -> u16 {
    let headers = [
        ("content-type", "application/json"),
        ("authorization", &format!("Bearer {}", *BEARER)),
        ("cookie", &format!("session={COOKIE}")),
        ("user-agent", USER_AGENT),
        ("x-forwarded-for", ADDRESS),
        ("forwarded", &format!("for={ADDRESS}")),
        ("referer", &format!("https://marker.example/?q={QUERY}")),
    ];
    request_on(port, method, path, &headers, body).status
}

fn send(server: &Server, method: &str, path: &str, body: &str) -> u16 {
    send_to(server.port, method, path, body)
}

/// A body with every personal value.
fn person(name: &str) -> String {
    let description = format!("{E_MAIL} {PHONE} {PASSWORD}");
    serde_json::json!({ "name": name, "description": description }).to_string()
}

/// Requests that the service refuses: unknown routes and members, invalid values and texts, a
/// token that proves nobody.
fn send_refused(server: &Server) -> Vec<u16> {
    let query = format!("?email={}&q={QUERY}", E_MAIL.replace('+', "%2B"));
    [
        (QUERY, "/ping".to_owned(), String::new()),
        ("GET", format!("/{QUERY}/{E_MAIL}"), String::new()),
        ("GET", format!("{RESOURCES}/{QUERY}{query}"), String::new()),
        ("GET", format!("/api/roles{query}"), String::new()),
        ("POST", RESOURCES.to_owned(), person(&NAME.repeat(20))),
        (
            "POST",
            RESOURCES.to_owned(),
            format!("{{\"{PASSWORD}\": \"{E_MAIL}\""),
        ),
        (
            "POST",
            "/api/user-roles".to_owned(),
            format!("{{\"userId\": \"{E_MAIL}\"}}"),
        ),
        ("DELETE", format!("{RESOURCES}{query}"), String::new()),
        (
            "POST",
            "/api/graphql".to_owned(),
            format!("{{\"query\": \"{{ {PASSWORD} }}\"}}"),
        ),
    ]
    .iter()
    .map(|(method, path, body)| send(server, method, path, body))
    .collect()
}

/// The variables of a `serve` that starts, with `replaced` in the place of its own.
fn started(pool_url: &str, replaced: &[(&'static str, &str)]) -> Server {
    let mut owned = stack_with(pool_url);
    owned.retain(|(name, _)| !replaced.iter().any(|(other, _)| name == other));
    let mut variables: Vec<_> = owned
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    variables.extend_from_slice(replaced);
    serve(&Scratch::new(), &variables)
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn requests_that_succeed_or_are_refused_show_nothing_of_the_client(pool: PgPool) {
    let server = started(&database_url(&pool).await, &[]);

    let created = send(&server, "POST", RESOURCES, &person(NAME));
    let refused = send_refused(&server);

    assert_eq!(created, 201);
    assert!(refused.iter().all(|status| *status < 500), "{refused:?}");
    assert!(
        refused.contains(&404) && refused.contains(&422) && refused.contains(&401),
        "{refused:?}"
    );
    assert_safe_and_clear(&ended(server.terminate()));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_log_store_that_is_away_is_named_by_the_health_check(pool: PgPool) {
    let server = started(
        &database_url(&pool).await,
        &[("LOKI_QUERY_URL", "http://127.0.0.1:1")],
    );

    let health = send(&server, "GET", &format!("/api/health?q={QUERY}"), "");

    let lines = ended(server.terminate());
    assert!(health >= 500, "{health}");
    assert_safe_and_clear(&lines);
    assert_failed(
        &lines,
        ("access_log.query", "log_store", "connection_refused"),
    );
    assert_failed(&lines, ("health.probe", "log_store", "unavailable"));
}

fn dead_database() -> String {
    format!("postgres://app:{DATABASE_PASSWORD}@127.0.0.1:1/app")
}

/// The Kafka variables of a broker that is away, with a password.
const DEAD_BROKER: [(&str, &str); 5] = [
    ("KAFKA_BOOTSTRAP_SERVERS", "127.0.0.1:1"),
    ("KAFKA_SASL_USERNAME", "marker"),
    ("KAFKA_SASL_PASSWORD", BROKER_PASSWORD),
    ("KAFKA_BOOTSTRAP_SASL_USERNAME", "marker"),
    ("KAFKA_BOOTSTRAP_SASL_PASSWORD", BROKER_PASSWORD),
];

/// Runs a command that must fail and returns its log. What it prints beside it must show no marker
/// either.
fn failed_command(arguments: &[&str], variables: &[(&str, &str)]) -> Vec<Value> {
    let output = Scratch::new().run(arguments, variables);
    assert!(!output.status.success());
    let lines: Vec<Value> = [stdout(&output), stderr(&output)]
        .iter()
        .flat_map(|text| json_lines(text))
        .collect();
    assert_safe_and_clear(&lines);
    lines
}

#[test]
fn a_start_without_the_database_names_the_cause_and_no_secret() {
    let database = dead_database();
    let mut variables = DEAD_BROKER.to_vec();
    variables.extend([
        ("APP_ENV", "test"),
        ("DATABASE_URL", database.as_str()),
        ("DATABASE_ACQUIRE_TIMEOUT", "500ms"),
    ]);

    let lines = failed_command(&["serve"], &variables);

    assert_failed(&lines, ("service.serve", "process", "connection_refused"));
}

#[test]
fn a_gateway_without_any_dependency_names_the_causes_and_no_secret() {
    let cache = format!("redis://:{CACHE_PASSWORD}@127.0.0.1:1");
    let mut variables = DEAD_BROKER.to_vec();
    variables.push(("RATE_LIMIT_STORE_URL", cache.as_str()));
    let (mut server, ports) = gateway(&Scratch::new(), &variables);

    let answers: Vec<u16> = [ports.public, ports.internal, ports.probe, ports.decision]
        .into_iter()
        .map(|port| send_to(port, "GET", &format!("/api/users/{E_MAIL}?q={QUERY}"), ""))
        .collect();
    let refused = send_refused(&server);
    server.read_until("the state topic cannot be inspected; the gateway does not start yet");

    let lines = ended(server.terminate());
    assert!(
        answers.iter().chain(&refused).all(|status| *status >= 400),
        "{answers:?} {refused:?}"
    );
    assert_safe_and_clear(&lines);
    assert_failed(
        &lines,
        (
            "kafka.inspect_topics",
            "message_broker",
            "connection_refused",
        ),
    );
}

#[test]
fn a_command_without_its_dependency_names_the_cause_and_no_secret() {
    let database = dead_database();
    let mut variables = DEAD_BROKER.to_vec();
    variables.extend([
        ("DATABASE_URL", database.as_str()),
        ("DATABASE_WAIT_TIMEOUT", "1s"),
    ]);
    let user = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";

    let migrate = failed_command(&["migrate"], &variables);
    let bootstrap = failed_command(&["iam-bootstrap", "--admin-user", user], &variables);
    let drain = failed_command(&["drain"], &[("GATEWAY_PROBE_LISTEN", "127.0.0.1:1")]);

    for (lines, operation) in [
        (&migrate, "database.migrate"),
        (&bootstrap, "iam.bootstrap"),
    ] {
        assert_failed(
            lines,
            ("database.connect", "database", "connection_refused"),
        );
        assert_failed(lines, (operation, "database", "connection_refused"));
    }
    assert_failed(&drain, ("gateway.drain", "process", "connection_refused"));
}

/// The first entry of a command that tries for minutes; the command is ended after it.
fn first_line(mut command: Command) -> Vec<Value> {
    let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    let read = BufReader::new(child.stderr.take().unwrap()).read_line(&mut line);
    child.kill().unwrap();
    child.wait().unwrap();
    read.unwrap();
    json_lines(&line)
}

#[test]
fn a_route_registration_without_the_gateway_names_the_cause_and_shows_no_token() {
    let scratch = Scratch::new();
    scratch.write("token", &BEARER);
    scratch.write(
        "routes.json",
        r#"{"host": "api.example.test", "routes": []}"#,
    );

    let lines = first_line(scratch.service(
        &["route-register"],
        &[
            ("ROUTE_SERVICE", "users"),
            ("ROUTE_FILE", "routes.json"),
            ("ROUTE_GATEWAY_URL", "http://127.0.0.1:1"),
            ("ROUTE_TOKEN_FILE", "token"),
        ],
    ));

    assert_safe_and_clear(&lines);
    assert_failed(
        &lines,
        ("routes.register", "upstream", "connection_refused"),
    );
}

#[test]
fn a_configuration_or_a_command_line_that_is_refused_is_never_echoed() {
    let database = format!("mysql://{NAME}:{DATABASE_PASSWORD}@db/app");
    let cache = format!("http://user:{CACHE_PASSWORD}@cache");
    let mut variables = DEAD_BROKER.to_vec();
    variables.extend([
        ("DATABASE_URL", database.as_str()),
        ("APP_PORT", PHONE),
        ("LOG_LEVEL", "debug"),
        ("RATE_LIMIT_STORE_URL", cache.as_str()),
    ]);
    let option = format!("--app-port={PHONE}");
    let unknown = format!("--{PASSWORD}={E_MAIL}");

    for arguments in [
        &["serve"][..],
        &["gateway"],
        &["check-config"],
        &["check-config", "--mode", "gateway"],
        &["migrate"],
        &["serve", &option],
    ] {
        let lines = failed_command(arguments, &variables);
        assert_failed(&lines, ("configuration.load", "process", "configuration"));
    }
    for arguments in [
        &["migrate", "--database-max-connections", &unknown][..],
        &["iam-bootstrap", &unknown],
    ] {
        let lines = failed_command(arguments, &[]);
        assert_failed(&lines, ("command.parse", "process", "configuration"));
    }
    for arguments in [
        &["iam-bootstrap", "--admin-user", E_MAIL][..],
        &["iam-bootstrap", "--admin-service", NAME],
        &["iam-bootstrap", "--without-admin", "--iam-host", E_MAIL],
        &["iam-bootstrap", "--without-admin", "--principal", E_MAIL],
        &["iam-bootstrap", "--without-admin", "--role", E_MAIL],
    ] {
        let lines = failed_command(arguments, &[]);
        assert_failed(&lines, ("iam.bootstrap", "process", "configuration"));
    }
}

/// The proof that the checks above can fail: a request id that is a UUID is logged as it arrives,
/// so a marker that is sent as one must be found in the log of the real binary.
#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_value_that_the_binary_does_log_is_reported_as_a_leak(pool: PgPool) {
    let leaked = "7f3a7f3a-7f3a-4f3a-8f3a-7f3a7f3a7f3a";
    let server = started(&database_url(&pool).await, &[]);
    let _answer = server.request("GET", "/ping", &[("x-request-id", leaked)], "");

    let found = leaks(&[Marker("request id", leaked)], &ended(server.terminate()));

    assert_eq!(
        found,
        ["the request id leaks as text in String(\"request completed\")"]
    );
}
