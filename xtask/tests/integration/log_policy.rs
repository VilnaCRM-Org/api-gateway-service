//! The binary against the real workspace (exit 0) and against a workspace that leaks (exit 1).

use std::fs;
use std::path::PathBuf;

use super::support::{run, workspace_root};

/// A workspace with one log statement, removed when the value is dropped.
struct Leaking(PathBuf);

impl Leaking {
    fn new(statement: &str) -> Self {
        let root = std::env::temp_dir().join(format!("xtask-log-policy-{}", std::process::id()));
        for (name, text) in [
            (
                "shared/logging/src/fields.rs",
                "const COMMON: &[&str] = &[];",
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
    let workspace = Leaking::new("fn a() { tracing::info!(request = ?request, \"received\"); }");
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
