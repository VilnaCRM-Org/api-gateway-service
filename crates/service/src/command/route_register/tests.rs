use std::path::PathBuf;
use std::process::ExitCode;

use super::run;
use crate::bootstrap::route_register::stub::{Stub, TOKEN, answer, serving};
use crate::cli::RouteRegisterArgs;

/// The exit status and both outputs of a run against `stub` with the route file `text`.
fn outcome(stub: &Stub, text: &str) -> (ExitCode, String, String) {
    let file: PathBuf = stub.token_file.with_extension("json");
    std::fs::write(&file, text).unwrap();
    let args = RouteRegisterArgs {
        service: Option::from("users".to_owned()),
        file: Option::from(file.display().to_string()),
        gateway_url: Option::from(stub.url.clone()),
        token_file: Option::from(stub.token_file.display().to_string()),
    };
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let status = run(&args, &mut stdout, &mut stderr);
    std::fs::remove_file(&file).unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (status, text(stdout), text(stderr))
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
            "registered the routes of users on api.example.test\n".to_owned(),
            String::new()
        )
    );
    assert_eq!(
        equal,
        (
            ExitCode::SUCCESS,
            "nothing to change in the routes of users on api.example.test\n".to_owned(),
            String::new()
        )
    );
}

#[test]
fn a_refusal_exits_with_1_and_shows_no_token() {
    let stub = serving(vec![answer("401 Unauthorized", "", "{}")]);

    let (status, stdout, stderr) = outcome(&stub, NO_ROUTES);

    assert_eq!(status, ExitCode::from(1));
    assert_eq!(stdout, "");
    assert_eq!(
        stderr,
        "error: GET /api/route-configurations/api.example.test was refused with 401 Unauthorized: \
         no reason given\n"
    );
    assert!(stub.requests()[0].contains(TOKEN));
}

#[test]
fn a_problem_of_the_variables_or_the_file_exits_with_2_and_sends_nothing() {
    let stub = serving(vec![empty_set()]);
    let mut stderr = Vec::new();

    let missing = run(&RouteRegisterArgs::default(), &mut Vec::new(), &mut stderr);
    let (malformed, _stdout, reason) = outcome(&stub, "{}");

    assert_eq!(missing, ExitCode::from(2));
    let lines = String::from_utf8(stderr).unwrap();
    assert_eq!(lines.lines().count(), 4);
    assert!(lines.starts_with("ROUTE_SERVICE: is required\n"));
    assert_eq!(malformed, ExitCode::from(2));
    assert!(reason.starts_with("ROUTE_FILE: is no route file: "));
    assert_eq!(stub.requests().len(), 0);
}
