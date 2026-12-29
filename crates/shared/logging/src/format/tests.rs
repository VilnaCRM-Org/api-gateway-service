use std::io;
use std::sync::{Arc, Mutex};

use rstest::rstest;
use serde_json::{Value, json};
use tracing::Dispatch;
use tracing_subscriber::fmt::format::JsonFields;

use super::{Identity, InvalidDirectives, JsonLines, level_filter};
use crate::failure::{Dependency, DependencyFailure, ErrorKind};
use crate::{log_failure, panic};

/// A log that the test reads back.
#[derive(Debug, Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_poisoned| io::ErrorKind::Other)?
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The lines that `write` logs, with a service that may also write the field `seats`.
fn lines_of(write: impl FnOnce()) -> Vec<Value> {
    let captured = Captured::default();
    let sink = captured.clone();
    let identity = Identity {
        service: "example",
        release: "1.2.3".to_owned(),
        environment: "test".to_owned(),
    };
    let subscriber = tracing_subscriber::fmt()
        .event_format(JsonLines::new(identity, &["seats"]))
        .fmt_fields(JsonFields::new())
        .with_writer(move || sink.clone())
        .finish();
    tracing::dispatcher::with_default(&Dispatch::new(subscriber), write);
    let bytes = captured.0.lock().unwrap().clone();
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_line_names_who_wrote_it_and_keeps_listed_fields_only() {
    let lines = lines_of(|| {
        tracing::info!(
            count = 3_u64,
            offset = -1_i64,
            value = 0.5_f64,
            seats = true,
            reason = "from john@example.com",
            nickname = "Johnny",
            "saved for {}",
            "john@example.com"
        );
    });

    let mut line = lines[0].clone();
    let timestamp = line["timestamp"].take();
    assert!(timestamp.as_str().unwrap().ends_with('Z'), "{timestamp}");
    assert_eq!(
        line,
        json!({
            "timestamp": null,
            "level": "INFO",
            "service": "example",
            "release": "1.2.3",
            "environment": "test",
            "target": "shared_logging::format::tests",
            "message": "saved for [REDACTED]",
            "count": 3,
            "offset": -1,
            "value": 0.5,
            "seats": true,
            "reason": "from [REDACTED]",
            "nickname": "[REDACTED]",
        })
    );
}

#[test]
fn an_event_without_a_message_says_where_it_comes_from() {
    let lines = lines_of(|| tracing::info!(target: "metrics", metric = "seats_taken_total"));

    assert_eq!(lines[0]["message"], "metrics");
    assert_eq!(lines[0]["metric"], "seats_taken_total");
}

#[test]
fn a_value_without_a_known_form_is_redacted() {
    let identity = Identity {
        service: "example",
        release: "1.2.3".to_owned(),
        environment: "test".to_owned(),
    };
    let format = JsonLines::new(identity, &["seats"]);

    for value in [json!(["John"]), json!({"name": "John"})] {
        assert_eq!(format.admit("seats", value), "[REDACTED]");
    }
    assert_eq!(format.admit("seats", json!(null)), json!(null));
}

#[test]
fn a_line_inside_spans_names_the_request_on_its_top_level() {
    let lines = lines_of(|| {
        let request = tracing::info_span!(
            "http.request",
            request_id = "r-1",
            trace_id = "t-1",
            http.route = "/users/{id}",
            url.path = "/users/John",
        );
        request.in_scope(|| tracing::info_span!("call").in_scope(|| tracing::warn!("slow")));
        tracing::info!("outside");
    });

    let request = json!({
        "name": "http.request",
        "request_id": "r-1",
        "trace_id": "t-1",
        "http.route": "/users/{id}",
        "url.path": "[REDACTED]",
    });
    assert_eq!(lines[0]["request_id"], "r-1");
    assert_eq!(lines[0]["trace_id"], "t-1");
    assert_eq!(lines[0]["span"], json!({"name": "call"}));
    assert_eq!(lines[0]["spans"], json!([request, {"name": "call"}]));
    assert_eq!(lines[1].get("span"), None);
    assert_eq!(lines[1].get("request_id"), None);
}

#[test]
fn a_failure_is_one_line_with_its_operation_dependency_and_kind() {
    let error = io::Error::other("refused for app:hunter2@db password=hunter2");
    let lines = lines_of(|| {
        let failure = DependencyFailure::caused_by("role.find", Dependency::Database, &error)
            .with_code("28P01")
            .on_attempt(2);
        log_failure!(ERROR, failure, "the role could not be read"; count = 1);
    });

    let mut line = lines[0].clone();
    line.as_object_mut().unwrap().remove("timestamp");
    assert_eq!(
        line,
        json!({
            "level": "ERROR",
            "service": "example",
            "release": "1.2.3",
            "environment": "test",
            "target": "shared_logging::format::tests",
            "message": "the role could not be read",
            "operation": "role.find",
            "dependency": "database",
            "error": "refused for app:[REDACTED] password=[REDACTED]",
            "error.kind": "other",
            "error.code": "28P01",
            "attempt": 2,
            "count": 1,
        })
    );
}

#[test]
fn a_panic_is_one_line_with_its_place_and_without_its_values() {
    let name = "John";
    let lines = lines_of(|| {
        panic::install_hook();
        let _fixed = std::panic::catch_unwind(|| panic!("a fixed text"));
        let _formatted = std::panic::catch_unwind(|| panic!("no user {name}"));
        let _unwrap = std::panic::catch_unwind(|| name.parse::<u8>().unwrap());
        let _other = std::panic::catch_unwind(|| std::panic::panic_any(7));
        drop(std::panic::take_hook());
    });

    let texts: Vec<&str> = lines
        .iter()
        .map(|line| line["panic"].as_str().unwrap())
        .collect();
    assert_eq!(
        texts,
        [
            "a fixed text",
            "a message with values, which is not logged",
            "called `Result::unwrap()` on an `Err` value",
            "a message with values, which is not logged",
        ]
    );
    for line in &lines {
        assert_eq!(line["message"], "panic");
        assert_eq!(line["operation"], "process.panic");
        assert_eq!(line["dependency"], "process");
        assert_eq!(line["error.kind"], ErrorKind::Panic.as_str());
        let place = line["panic.location"].as_str().unwrap();
        assert!(place.contains("format/tests.rs:"), "{place}");
    }
}

#[test]
fn an_entry_of_the_log_crate_keeps_its_module() {
    // What `tracing-log` hands over for an entry of a library that uses `log`.
    let lines = lines_of(|| {
        tracing::info!(target: "log", { log.target = "krafka::client", log.line = 7 }, "connected");
    });

    assert_eq!(lines[0]["target"], "krafka::client");
    assert_eq!(lines[0].get("log.line"), None);
}

#[rstest]
#[case("info", false)]
#[case("warn,krafka=error", false)]
#[case("off", false)]
#[case("debug", true)]
#[case("info,krafka=trace", true)]
fn debug_and_trace_are_for_development(#[case] directives: &str, #[case] verbose: bool) {
    assert!(level_filter(directives, true).is_ok());
    assert_eq!(level_filter(directives, false).is_err(), verbose);
}

#[test]
fn a_refusal_says_what_the_directives_must_be_and_never_repeats_them() {
    let verbose = level_filter("debug", false).unwrap_err();
    let unreadable = level_filter("x=y", true).unwrap_err();

    assert!(matches!(verbose, InvalidDirectives::TooVerbose));
    assert_eq!(
        verbose.to_string(),
        "must not switch on `debug` or `trace` outside development"
    );
    assert_eq!(
        unreadable.to_string(),
        "must be a list of `tracing` filter directives"
    );
}
