//! The binary against the real workspace (exit 0) and against a workspace that leaks (exit 1).

use std::fs;
use std::path::PathBuf;

use rstest::rstest;

use super::support::{run, workspace_root};

/// A workspace with one log statement, removed when the value is dropped.
struct Leaking(PathBuf);

impl Leaking {
    fn new(name: &str, statement: &str) -> Self {
        let process = std::process::id();
        let root = std::env::temp_dir().join(format!("xtask-log-policy-{process}-{name}"));
        for (name, text) in [
            (
                "shared/logging/src/fields.rs",
                "const COMMON: &[&str] = &[\"message\", \"reason\"];",
            ),
            (
                "service/src/telemetry/fields.rs",
                "const SERVICE: &[&str] = &[];",
            ),
            ("service/src/lib.rs", statement),
        ] {
            let path = root.join("crates").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        Self(root)
    }
}

impl Drop for Leaking {
    fn drop(&mut self) {
        // A directory that cannot be removed is left to the cleanup of the operating system.
        let _removed = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_real_workspace_logs_nothing_it_must_not() {
    let root = workspace_root().display().to_string();

    let run = run(&["log-policy", "--root", &root], &[]);

    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.starts_with("log policy: ok ("), "{}", run.stdout);
}

#[test]
fn a_statement_that_logs_a_whole_request_is_refused() {
    let workspace = Leaking::new(
        "request",
        "fn a() { tracing::info!(request = ?request, \"received\"); }",
    );
    let root = workspace.0.display().to_string();

    let run = run(&["log-policy", "--root", &root], &[]);

    assert_eq!(run.code, Some(1), "{}", run.stderr);
    for expected in [
        "crates/service/src/lib.rs:1: `request`: a Debug value can hold anything",
        "crates/service/src/lib.rs:1: `request`: the field is on no list",
        "log policy: 2 violation(s)",
    ] {
        assert!(run.stdout.contains(expected), "{}", run.stdout);
    }
}

/// The ways around the gate that a review found, each in a workspace of its own.
#[rstest]
#[case::made_message(
    "made",
    r#"fn a() { let message = format!("for {who}"); tracing::info!("{message}"); }"#,
    "a message is a literal, a constant or a &'static str"
)]
#[case::made_failure(
    "failure",
    r#"fn a() { let message = format!("for {who}"); log_failure!(WARN, failure, message); }"#,
    "a message is a literal, a constant or a &'static str"
)]
#[case::handed_message(
    "handed",
    r#"fn log_done(message: &str) { tracing::info!("{message}"); }"#,
    "a message is a literal, a constant or a &'static str"
)]
#[case::one_letter_error(
    "error",
    r#"fn a() { tracing::info!(reason = %e, "failed"); }"#,
    "log an error only through log_failure!"
)]
#[case::personal_value(
    "personal",
    r#"fn a() { tracing::info!(reason = %user.email, "done"); }"#,
    "the name of personal data, of a credential"
)]
#[case::request_part(
    "request-part",
    r#"fn a() { tracing::info!(reason = %problem, "refused"); }"#,
    "of a part of a request"
)]
#[case::direct_output(
    "output",
    "fn a() { std::io::stdout().write_all(text); }",
    "write through a log macro"
)]
#[case::renamed_macro(
    "renamed",
    "use tracing::info as note;",
    "keep the name of a log macro"
)]
#[case::logged_result(
    "result",
    "#[instrument(skip_all, ret, err)] fn a() -> User { b }",
    "never ret or err"
)]
#[case::made_span_message(
    "span",
    "#[instrument(skip_all, fields(message = ?user))] fn a() {}",
    "a Debug value can hold anything"
)]
#[case::readable_secret(
    "secret",
    "#[derive(Debug)] struct Init { authorization: Option<String> }",
    "derived Debug output shows this field"
)]
fn a_way_around_the_gate_is_refused(
    #[case] name: &str,
    #[case] statement: &str,
    #[case] expected: &str,
) {
    let workspace = Leaking::new(name, statement);
    let root = workspace.0.display().to_string();

    let run = run(&["log-policy", "--root", &root], &[]);

    assert_eq!(run.code, Some(1), "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains(expected), "{}", run.stdout);
}
