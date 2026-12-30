use std::fs;

use super::*;

/// A workspace in the temporary directory that is removed when the value is dropped.
#[derive(Debug)]
struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("log-policy-{}-{name}", std::process::id()));
        let workspace = Self(root);
        workspace.write(
            "crates/shared/logging/src/fields.rs",
            "pub const COMMON: &[&str] = &[\"count\"];",
        );
        workspace.write(
            "crates/service/src/telemetry/fields.rs",
            "pub const SERVICE: &[&str] = &[\"tenant\"];",
        );
        workspace
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // A directory that cannot be removed is left to the cleanup of the operating system.
        let _removed = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_workspace_without_a_violation_is_clean() {
    let workspace = Workspace::new("clean");
    workspace.write(
        "crates/service/src/lib.rs",
        "fn a() { info!(count, tenant, \"x\"); }",
    );
    workspace.write(
        "crates/shared/logging/src/failure.rs",
        "macro_rules! log_failure { () => { event!($fields) } }",
    );
    workspace.write("crates/service/src/tests.rs", "fn a() { info!(user); }");

    let outcome = run(&workspace.0).unwrap();

    assert!(outcome.clean, "{}", outcome.report);
    assert_eq!(
        outcome.report,
        "log policy: ok (3 source files, 0 values files)"
    );
}

#[test]
fn every_violation_is_one_line_with_its_place() {
    let workspace = Workspace::new("broken");
    workspace.write(
        "crates/a/infrastructure/src/lib.rs",
        "fn a() {\n    warn!(user, \"x\");\n    load().await.ok();\n}",
    );
    workspace.write(
        "crates/a/application/src/lib.rs",
        "fn a() { b.await.ok(); }",
    );
    workspace.write("deploy/chart/values.yaml", "env:\n  LOG_LEVEL: debug\n");
    workspace.write("deploy/other.yml", "logLevel: info\n");
    workspace.write("deploy/README.md", "LOG_LEVEL: debug\n");

    let outcome = run(&workspace.0).unwrap();

    assert!(!outcome.clean);
    let lines: Vec<_> = outcome.report.lines().collect();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[0].starts_with("crates/a/infrastructure/src/lib.rs:2: `user`: the field is"));
    assert!(lines[1].starts_with("crates/a/infrastructure/src/lib.rs:3: `ok`: the cause is"));
    assert!(lines[2].starts_with("deploy/chart/values.yaml:2: `LOG_LEVEL`: debug and trace"));
    assert_eq!(
        lines[3],
        "log policy: 3 violation(s) (4 source files, 2 values files)"
    );
}

#[test]
fn a_workspace_without_the_lists_gives_no_verdict() {
    let workspace = Workspace::new("lists");
    workspace.write(
        "crates/service/src/telemetry/fields.rs",
        "const OTHER: u8 = 1;",
    );

    let missing = run(&workspace.0).unwrap_err().to_string();
    workspace.write("crates/service/src/telemetry/fields.rs", "const OTHER: (");
    let broken = run(&workspace.0).unwrap_err().to_string();

    assert!(missing.ends_with("has no list `SERVICE` of field names"));
    assert!(broken.starts_with("cannot read the tokens of "), "{broken}");
}

#[test]
fn a_source_that_is_no_rust_gives_no_verdict() {
    let workspace = Workspace::new("tokens");
    workspace.write("crates/service/src/lib.rs", "fn a( {");

    let failure = run(&workspace.0).unwrap_err().to_string();

    assert!(
        failure.starts_with("cannot read the tokens of crates/service/src/lib.rs: "),
        "{failure}"
    );
}

#[test]
fn every_rule_says_what_to_do() {
    let rules = [
        (Rule::DebugValue, "Debug"),
        (Rule::RawError, "log_failure!"),
        (Rule::ErrorLevel, "log_failure!"),
        (Rule::UnknownField, "telemetry/fields.rs"),
        (Rule::MessageValue, "a constant"),
        (Rule::PersonalValue, "do not log it"),
        (Rule::Renamed, "keep the name"),
        (Rule::ReadableSecret, "shared_logging::Sensitive"),
        (Rule::Instrument, "skip_all"),
        (Rule::DirectOutput, "a log macro"),
        (Rule::LostCause, "// log-policy: "),
        (Rule::DebugLevel, "development"),
    ];

    for (rule, hint) in rules {
        assert!(rule.text().contains(hint), "{rule:?}");
    }
}
