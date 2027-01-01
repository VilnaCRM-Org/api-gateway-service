use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use test_support::log::LogRecorder;

use super::run;
use crate::bootstrap::route_register::stub::{Stub, TOKEN, answer, serving};
use crate::cli::RouteRegisterArgs;

/// The entries of the service, without the ones of the HTTP client: the message with the reason or the cause of a failure.
fn entries(recorder: &LogRecorder) -> Vec<String> {
    recorder
        .lines()
        .iter()
        .filter(|line| line.target.starts_with("service::"))
        .map(|line| {
            [
                "variable",
                "reason",
                "error.kind",
                "error",
                "target_service",
                "host",
            ]
            .iter()
            .filter_map(|name| line.field(name))
            .fold(line.message.clone(), |text, field| {
                format!("{text} | {field}")
            })
        })
        .collect()
}

/// How long a run may take: against the stub it ends at once, but one that finds no gateway asks
/// again for minutes.
const BOUND: Duration = Duration::from_secs(10);

/// The exit status and the log of a run with `args`, which must end within [`BOUND`].
fn finished(args: RouteRegisterArgs) -> (ExitCode, Vec<String>) {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let (recorder, _guard) = LogRecorder::install();
        let status = run(&args);
        sender.send((status, entries(&recorder)))
    });
    receiver.recv_timeout(BOUND).expect("the command ends")
}

/// The exit status and the log of a run against `stub` with the route file `text`.
fn outcome(stub: &Stub, text: &str) -> (ExitCode, Vec<String>) {
    let file: PathBuf = stub.token_file.with_extension("json");
    std::fs::write(&file, text).unwrap();
    let args = RouteRegisterArgs {
        service: Option::from("users".to_owned()),
        file: Option::from(file.display().to_string()),
        gateway_url: Option::from(stub.url.clone()),
        token_file: Option::from(stub.token_file.display().to_string()),
    };
    let outcome = finished(args);
    std::fs::remove_file(&file).unwrap();
    outcome
}

const NO_ROUTES: &str = r#"{"host": "api.example.test", "routes": []}"#;

const ONE_ROUTE: &str = r#"{"host": "api.example.test", "routes": [{
    "methods": ["GET"], "pathPattern": "/a", "service": "users",
    "upstreamId": "0198c0de-0000-7000-8000-000000000001"
}]}"#;

fn empty_set() -> String {
    answer("200 OK", "etag: \"1\"\r\n", r#"{"routes": []}"#)
}

#[test]
fn a_run_says_whether_it_wrote_the_routes() {
    let complete = "iam-policy-version: 2\r\niam-propagation: complete\r\n";
    let stub = serving(vec![
        empty_set(),
        answer("200 OK", complete, "{}"),
        empty_set(),
    ]);

    let written = outcome(&stub, ONE_ROUTE);
    let equal = outcome(&stub, NO_ROUTES);

    assert_eq!(
        written,
        (
            ExitCode::SUCCESS,
            vec!["registered the routes | users | api.example.test".to_owned()]
        )
    );
    assert_eq!(
        equal,
        (
            ExitCode::SUCCESS,
            vec!["nothing to change in the routes | users | api.example.test".to_owned()]
        )
    );
}

#[test]
fn a_refusal_exits_with_1_and_shows_no_token() {
    let stub = serving(vec![answer("401 Unauthorized", "", "{}")]);

    let (status, entries) = outcome(&stub, NO_ROUTES);

    assert_eq!(status, ExitCode::from(1));
    assert_eq!(
        entries,
        [
            "command failed | other | GET /api/route-configurations/api.example.test was refused \
             with 401 Unauthorized: no reason given"
        ]
    );
    assert!(stub.requests()[0].contains(TOKEN));
}

#[test]
fn a_problem_of_the_variables_or_the_file_exits_with_2_and_sends_nothing() {
    let stub = serving(vec![empty_set()]);
    let missing = finished(RouteRegisterArgs::default());
    let malformed = outcome(&stub, "{}");

    assert_eq!(missing.0, ExitCode::from(2));
    assert_eq!(missing.1.len(), 4);
    assert!(missing.1[0].contains("ROUTE_SERVICE | is required"));
    assert_eq!(malformed.0, ExitCode::from(2));
    assert!(malformed.1[0].contains("ROUTE_FILE | is no route file: "));
    assert_eq!(stub.requests().len(), 0);
}
