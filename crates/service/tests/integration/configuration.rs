//! The completeness of the configuration of both run modes (Story 16.1, FR-55): every variable the
//! command line declares hides its value, is documented with its default or requirement and its mode,
//! and has the local default that `.env` and `.env.test` give it; the committed local defaults are a
//! valid configuration of both modes; the variables the design removed appear nowhere.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::support::{Scratch, stderr, stdout};

/// The variables the IAM design removed (FR-55): no environment file and no environment document
/// names one.
const REMOVED_VARIABLES: [&str; 14] = [
    "USER_SERVICE_BASE_URL",
    "USER_SERVICE_TIMEOUT",
    "JWT_PUBLIC_KEYS",
    "TOKEN_CACHE_TTL",
    "AUTHZ_CACHE_TTL",
    "AUTHZ_CACHE_MAX_ENTRIES",
    "POLICY_EPOCH_POLL_INTERVAL",
    "POLICY_STALE_GRACE",
    "RECONCILIATION_INTERVAL",
    "IAM_EVENTS_QUEUE_URL",
    "USER_EVENTS_QUEUE_URL",
    "ACCESS_LOG_RETENTION",
    "ACCESS_LOG_ALLOW_SAMPLE_RATE",
    "ACCESS_LOG_BUFFER",
];

/// The declared variables that `.env` and `.env.test` leave unset on purpose: the template's own
/// settings whose built-in default is the local value, the optional settings, and the credentials and
/// certificates that only `SASL_SSL` and TLS deployments (outside `dev` and `test`) carry. Each has a
/// documented default or requirement all the same.
const WITHOUT_LOCAL_VALUE: &[&str] = &[
    "ACCESS_LOG_QUERY_PASSWORD",
    "ACCESS_LOG_QUERY_USERNAME",
    "ACCESS_LOG_STORE",
    "APP_HOST",
    "DATABASE_ACQUIRE_TIMEOUT",
    "DATABASE_MAX_CONNECTIONS",
    "DATABASE_PASSWORD",
    "DATABASE_RUNTIME_ROLE",
    "DATABASE_STATEMENT_TIMEOUT",
    "DATABASE_WAIT_TIMEOUT",
    "GATEWAY_TLS_CERT_FILE",
    "GATEWAY_TLS_KEY_FILE",
    "GATEWAY_ZONE",
    "HEALTH_PROBE_TIMEOUT",
    "HTTP_MAX_BODY_BYTES",
    "HTTP_REQUEST_TIMEOUT",
    "IAM_NAMESPACE",
    "KAFKA_BOOTSTRAP_SASL_PASSWORD",
    "KAFKA_BOOTSTRAP_SASL_USERNAME",
    "KAFKA_CA_FILE",
    "KAFKA_CLIENT_ID",
    "KAFKA_CONNECT_TIMEOUT",
    "KAFKA_PROBE_SASL_PASSWORD",
    "KAFKA_PROBE_SASL_USERNAME",
    "KAFKA_REQUEST_TIMEOUT",
    "KAFKA_RETRY_DELAY",
    "KAFKA_SASL_MECHANISM",
    "KAFKA_SASL_PASSWORD",
    "KAFKA_SASL_USERNAME",
    "KUBERNETES_SECRETS",
    "KUBERNETES_SECRETS_NAMESPACE",
    "POD_IP",
    "RATE_LIMIT_STORE_CA_FILE",
    "ROUTE_FILE",
    "ROUTE_GATEWAY_URL",
    "ROUTE_SERVICE",
    "ROUTE_TOKEN_FILE",
    "SERVICE_ACCOUNT_ALLOWLIST",
    "SERVICE_ACCOUNT_ROUTES",
    "SERVICE_ACCOUNT_AUDIENCE",
    "SHUTDOWN_GRACE_PERIOD",
];

/// The fewest variables the command line declares; a smaller count means the reader below lost sight
/// of the attributes.
const FEWEST_DECLARED_VARIABLES: usize = 100;

fn repository_root() -> PathBuf {
    fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).unwrap()
}

fn read(path: &str) -> String {
    fs::read_to_string(repository_root().join(path)).unwrap()
}

/// One variable of the command line: its name and whether its value is hidden from the help.
struct Declared {
    name: String,
    hidden: bool,
}

/// The `env` and `hide_env_values` of every `#[arg(...)]` attribute of the command line.
fn declared_variables() -> Vec<Declared> {
    read("crates/service/src/cli.rs")
        .split("#[arg(")
        .skip(1)
        .filter_map(|chunk| {
            let attribute = chunk.split(")]").next()?;
            let name = attribute.split("env = \"").nth(1)?.split('"').next()?;
            Some(Declared {
                name: name.to_owned(),
                hidden: attribute.contains("hide_env_values = true"),
            })
        })
        .collect()
}

/// `value` with every `${NAME}` replaced by the value of `NAME` in `values`, or by nothing.
fn expand(value: &str, values: &BTreeMap<String, String>) -> String {
    let mut expanded = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("${") {
        expanded.push_str(before);
        let Some((name, tail)) = after.split_once('}') else {
            rest = after;
            break;
        };
        expanded.push_str(values.get(name).map_or("", String::as_str));
        rest = tail;
    }
    expanded.push_str(rest);
    expanded
}

/// The assignments of the environment files `paths`, a later file overriding an earlier one, with
/// `PWD` the repository root as the test targets export it.
fn local_values(paths: &[&str]) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    values.insert(
        "PWD".to_owned(),
        repository_root().to_string_lossy().into_owned(),
    );
    for path in paths {
        for line in read(path).lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some((name, value)) = line.split_once('=') {
                let value = expand(value, &values);
                values.insert(name.trim().to_owned(), value);
            }
        }
    }
    values
}

/// The cells of the row that the environment document dedicates to `name`.
fn documented_row(document: &str, name: &str) -> Option<Vec<String>> {
    let prefix = format!("| `{name}` |");
    document
        .lines()
        .find(|line| line.starts_with(&prefix))
        .map(|line| line.split('|').map(|cell| cell.trim().to_owned()).collect())
}

/// The identifiers of `text`: the maximal runs of upper-case letters, digits and underscores.
fn identifiers(text: &str) -> BTreeSet<&str> {
    text.split(|character: char| {
        !(character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_')
    })
    .filter(|word| !word.is_empty())
    .collect()
}

#[test]
fn every_declared_variable_hides_its_value() {
    let declared = declared_variables();

    let names: BTreeSet<&str> = declared
        .iter()
        .map(|variable| variable.name.as_str())
        .collect();
    let visible: Vec<&str> = declared
        .iter()
        .filter(|variable| !variable.hidden)
        .map(|variable| variable.name.as_str())
        .collect();

    assert!(names.len() >= FEWEST_DECLARED_VARIABLES, "{}", names.len());
    assert!(visible.is_empty(), "values shown in the help: {visible:?}");
}

#[test]
fn every_declared_variable_has_a_documented_default_or_requirement_and_its_mode() {
    let document = read("docs/environment.md");

    let incomplete: Vec<String> = declared_variables()
        .into_iter()
        .map(|variable| variable.name)
        .filter(|name| {
            // Cells: the empty one before the first bar, the name, the format, the default, the
            // requirement, the use (which names the mode) and the template column.
            documented_row(&document, name).is_none_or(|cells| {
                cells.len() < 8 || cells.iter().skip(3).take(3).any(String::is_empty)
            })
        })
        .collect();

    assert!(
        incomplete.is_empty(),
        "no complete row in docs/environment.md: {incomplete:?}"
    );
}

#[test]
fn every_declared_variable_has_a_local_default_unless_it_is_listed_as_set_by_the_deployment() {
    let values = local_values(&[".env", ".env.test"]);
    let declared: BTreeSet<String> = declared_variables()
        .into_iter()
        .map(|variable| variable.name)
        .collect();

    let missing: Vec<&String> = declared
        .iter()
        .filter(|name| !WITHOUT_LOCAL_VALUE.contains(&name.as_str()))
        .filter(|name| !values.contains_key(name.as_str()))
        .collect();
    let stale: Vec<&&str> = WITHOUT_LOCAL_VALUE
        .iter()
        .filter(|name| !declared.contains(**name))
        .collect();

    assert!(
        missing.is_empty(),
        "no local default in .env or .env.test: {missing:?}"
    );
    assert!(stale.is_empty(), "listed but not declared: {stale:?}");
}

#[test]
fn the_committed_dev_defaults_are_a_valid_configuration_of_both_modes() {
    for mode in ["gateway", "control"] {
        let output = Command::new(env!("CARGO_BIN_EXE_service"))
            .args(["check-config", "--mode", mode])
            .env_clear()
            .current_dir(repository_root())
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(0), "{mode}: {}", stderr(&output));
        assert_eq!(stdout(&output), "configuration OK\n");
    }
}

#[test]
fn the_committed_test_defaults_are_a_valid_configuration_of_both_modes() {
    let values = local_values(&[".env", ".env.test"]);
    let variables: Vec<(&str, &str)> = values
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();

    for mode in ["gateway", "control"] {
        let scratch = Scratch::new();

        let output = scratch.run(&["check-config", "--mode", mode], &variables);

        assert_eq!(output.status.code(), Some(0), "{mode}: {}", stderr(&output));
        assert_eq!(stdout(&output), "configuration OK\n");
    }
}

#[test]
fn the_removed_variables_appear_in_no_environment_file_and_not_in_the_environment_document() {
    for path in [".env", ".env.test", "docs/environment.md"] {
        let text = read(path);
        let words = identifiers(&text);

        let found: Vec<&str> = REMOVED_VARIABLES
            .into_iter()
            .filter(|name| words.contains(name))
            .collect();

        assert!(
            found.is_empty(),
            "{path} names removed variables: {found:?}"
        );
    }
}

#[test]
fn the_identifier_reader_matches_whole_names_only() {
    let words = identifiers("JWT_PUBLIC_KEYS_FILE=x\n| `JWT_PUBLIC_KEYS` |\nLOG_ALLOW_SAMPLE_RATE");

    assert!(words.contains("JWT_PUBLIC_KEYS"));
    assert!(words.contains("JWT_PUBLIC_KEYS_FILE"));
    assert!(!words.contains("ACCESS_LOG_ALLOW_SAMPLE_RATE"));
    assert!(!identifiers("JWT_PUBLIC_KEYS_FILE=x").contains("JWT_PUBLIC_KEYS"));
}

#[test]
fn the_value_expander_substitutes_known_names_and_drops_unknown_ones() {
    let mut values = BTreeMap::new();
    values.insert("HOST".to_owned(), "db".to_owned());

    assert_eq!(expand("pg://${HOST}:${PORT}/x", &values), "pg://db:/x");
    assert_eq!(expand("plain", &values), "plain");
    assert_eq!(expand("open ${HOST", &values), "open HOST");
}
