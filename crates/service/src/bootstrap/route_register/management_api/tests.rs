use std::net::TcpListener;
use std::time::Duration;

use axum::http::HeaderValue;
use iam_domain::ServiceName;
use rstest::rstest;
use shared_logging::failure::install_classifier;
use test_support::log::{LogLine, LogRecorder};

use super::{MAX_ANSWER, MAX_REASON, ManagementApi, Stop, reason};
use crate::bootstrap::route_register::Patience;
use crate::bootstrap::route_register::stub::{answer, serving};
use crate::config::RouteRegisterSettings;
use crate::telemetry::{client_errors, transport_errors};

fn api(url: &str, token_file: &std::path::Path, patience: Patience) -> ManagementApi {
    let settings = RouteRegisterSettings {
        service: ServiceName::new("users").unwrap(),
        file: "/unused".into(),
        gateway_url: url.parse().unwrap(),
        token_file: token_file.to_owned(),
    };
    ManagementApi::new(&settings, patience)
}

fn patience(read: u64, write: u64) -> Patience {
    Patience {
        total: Duration::from_secs(20),
        pause: Duration::from_millis(1),
        read: Duration::from_millis(read),
        write: Duration::from_millis(write),
    }
}

/// The entries of failed requests, without what the HTTP client logs.
fn failures(recorder: &LogRecorder) -> Vec<LogLine> {
    let mut lines = recorder.lines();
    lines.retain(|line| line.field("operation") == Some("routes.register"));
    lines
}

/// The reason for another attempt.
fn again<T>(result: Result<T, Stop>) -> String {
    match result {
        Err(Stop::Again(reason)) => reason,
        Err(Stop::Final(error)) => panic!("the run ends with {error}"),
        Ok(_) => panic!("the request succeeds"),
    }
}

#[rstest]
#[case::read(50, 60_000)]
#[case::write(60_000, 50)]
#[tokio::test]
async fn a_silent_api_costs_the_time_of_the_request(#[case] read: u64, #[case] write: u64) {
    #[expect(
        clippy::disallowed_methods,
        reason = "a unit test holds a loopback port that never answers"
    )]
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    install_classifier(client_errors::classify);
    let stub = serving(Vec::new());
    let (recorder, _guard) = LogRecorder::install();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let api = api(&url, &stub.token_file, patience(read, write));

    let result = if read < write {
        api.route_set("/set").await.map(|_set| ())
    } else {
        let version = HeaderValue::from_static("\"1\"");
        let answer = api.replace("/set", version, String::new()).await;
        answer.map(|_answer| ())
    };

    assert!(again(result).ends_with(" /set got no answer in time"));
    let line = failures(&recorder).pop().unwrap();
    assert_eq!(line.field("dependency"), Some("upstream"));
    assert_eq!(line.field("error.kind"), Some("timeout"));
    assert_eq!(line.field("duration_ms"), Some("50"));
}

#[rstest]
#[case::error(answer("503 Service Unavailable", "", ""), ("unavailable", Some("503")))]
#[case::lost(String::new(), ("connection_lost", None))]
#[tokio::test]
async fn an_attempt_that_fails_is_logged_with_its_cause(
    #[case] given: String,
    #[case] (kind, code): (&str, Option<&str>),
) {
    install_classifier(transport_errors::classify);
    let stub = serving(vec![given]);
    let (recorder, _guard) = LogRecorder::install();
    let api = api(&stub.url, &stub.token_file, patience(5_000, 5_000));

    let _reason = again(api.route_set("/set").await.map(|_set| ()));

    let lines = failures(&recorder);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].level, tracing::Level::WARN);
    assert_eq!(lines[0].field("error.kind"), Some(kind));
    assert_eq!(lines[0].field("error.code"), code);
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_limit() {
    let page = r#"{"items":[]}"#;
    let padded = |length: usize| {
        let padding = " ".repeat(length.saturating_sub(page.len()));
        answer("200 OK", "", &format!("{page}{padding}"))
    };
    let stub = serving(vec![
        padded(MAX_ANSWER),
        padded(MAX_ANSWER.saturating_add(1)),
    ]);
    let api = api(&stub.url, &stub.token_file, patience(10_000, 10_000));

    assert!(api.entries("/list").await.unwrap().is_empty());
    assert!(again(api.entries("/list").await).starts_with("GET /list failed: "));
    assert_eq!(MAX_ANSWER, 8_388_608);
}

#[rstest]
#[case::no_document("<html>", "no reason given")]
#[case::empty("{}", "no reason given")]
#[case::detail(r#"{"detail":"No right."}"#, "No right.")]
#[case::violation(
    r#"{"violations":[{"propertyPath":"host","message":"Bad."}]}"#,
    "host: Bad."
)]
fn the_reason_of_a_refusal_is_one_line(#[case] body: &str, #[case] expected: &str) {
    assert_eq!(reason(body.as_bytes()), expected);
}

#[test]
fn a_long_or_strange_reason_is_cut_and_printed_in_ascii() {
    let detail = format!("a\u{202e}b{}", "c".repeat(2_000));
    let body = serde_json::json!({ "detail": detail }).to_string();

    let printed = reason(body.as_bytes());

    assert!(printed.starts_with("a bccc"));
    assert_eq!(printed.len(), MAX_REASON);
}
