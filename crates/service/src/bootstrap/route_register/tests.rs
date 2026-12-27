use std::time::Duration;

use axum::http::StatusCode;
use iam_domain::ServiceName;
use rstest::rstest;
use serde_json::{Value, json};

use super::stub::{Stub, TOKEN, answer, serving};
use super::{Patience, RELEASE, RegisterError, Registered, RouteFile, register};
use crate::config::RouteRegisterSettings;

const QUICK: Patience = Patience {
    total: Duration::from_secs(20),
    pause: Duration::from_millis(1),
    read: Duration::from_secs(5),
    write: Duration::from_secs(5),
};

const UPSTREAM: &str = "0198c0de-0000-7000-8000-000000000001";
const POLICY: &str = "0198c0de-0000-7000-8000-000000000002";
const COMPLETE: &str = "iam-policy-version: 7\r\niam-propagation: complete\r\n";

fn settings(stub: &Stub) -> RouteRegisterSettings {
    RouteRegisterSettings {
        service: users(),
        file: "/unused".into(),
        gateway_url: stub.url.parse().unwrap(),
        token_file: stub.token_file.clone(),
    }
}

fn users() -> ServiceName {
    ServiceName::new("users").unwrap()
}

/// The route file with `routes` on the host of the tests.
fn file(routes: &Value) -> RouteFile {
    let text = json!({"host": "api.example.test", "routes": routes}).to_string();
    RouteFile::parse(&text, &users()).unwrap()
}

/// A route of the service `users` that leaves every default out.
fn route(path: &str) -> Value {
    json!({"methods": ["GET"], "pathPattern": path, "service": "users", "upstreamId": UPSTREAM})
}

/// The same route as the server returns it.
fn stored_route(path: &str) -> Value {
    json!({
        "methods": ["GET"], "pathPattern": path, "service": "users", "upstreamId": UPSTREAM,
        "graphql": false, "streaming": false, "anonymous": false, "federated": false,
        "trustedDocumentsOnly": false, "enforcement": "enforce", "bodyLimitBytes": 1_048_576,
        "requestTimeoutMs": 30_000, "idleTimeoutMs": 60_000, "retryPolicy": "none",
        "ratePolicyIds": [],
    })
}

/// The answer with the stored `routes` and the version `etag`.
fn stored(etag: u8, routes: &[Value]) -> String {
    let body = json!({"host": "api.example.test", "version": etag, "routes": routes});
    answer(
        "200 OK",
        &format!("etag: \"{etag}\"\r\n"),
        &body.to_string(),
    )
}

fn written(status: &str, headers: &str) -> String {
    answer(status, headers, "{}")
}

fn stale() -> String {
    answer("412 Precondition Failed", "", "{}")
}

fn lost() -> String {
    String::new()
}

/// Registers one route against `answers`; the outcome and the first line of every request.
async fn one_route(answers: Vec<String>) -> (Result<Registered, RegisterError>, Vec<String>) {
    let stub = serving(answers);
    let outcome = register(&settings(&stub), &file(&json!([route("/a")])), QUICK).await;
    let lines = stub
        .requests()
        .iter()
        .map(|request| request.lines().next().unwrap().to_owned())
        .collect();
    (outcome, lines)
}

const GET: &str = "GET /api/route-configurations/api.example.test HTTP/1.1";
const PUT: &str = "PUT /api/route-configurations/api.example.test HTTP/1.1";

#[tokio::test]
async fn the_routes_of_the_service_are_replaced_and_those_of_others_stay_as_they_are() {
    // A field that this version of the client does not know has to survive.
    let foreign = json!({"pathPattern": "/notes", "service": "notes", "added": {"later": 1}});
    let stub = serving(vec![
        stored(
            4,
            &[foreign.clone(), stored_route("/old"), stored_route("/a")],
        ),
        written("200 OK", COMPLETE),
    ]);

    let outcome = register(
        &settings(&stub),
        &file(&json!([route("/a"), route("/new")])),
        QUICK,
    )
    .await;

    assert_eq!(outcome.unwrap(), Registered::Now);
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    let (head, body) = requests[1].split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with(PUT), "{head}");
    for header in [
        "authorization: Bearer s3cret-token",
        "content-type: application/json",
        "prefer: wait=propagated",
        "if-match: \"4\"",
    ] {
        assert!(head.lines().any(|line| line == header), "{header}: {head}");
    }
    let sent: Value = serde_json::from_str(body).unwrap();
    let routes = sent["routes"].as_array().unwrap();
    assert_eq!(routes[0], foreign);
    let paths: Vec<&Value> = routes.iter().map(|route| &route["pathPattern"]).collect();
    assert_eq!(paths, ["/notes", "/a", "/new"]);
}

#[tokio::test]
async fn names_are_looked_up_over_all_pages() {
    let entry = |id: &str, name: &str, service: &str| json!({"id": id, "name": name, "catalogService": service});
    let first = json!({"items": [entry(POLICY, "main", "notes")], "nextCursor": "a/b"});
    let second = json!({"items": [entry(UPSTREAM, "main", "users")]});
    let policies = json!({"items": [{"id": POLICY, "name": "slow"}], "nextCursor": null});
    let mut expected = stored_route("/a");
    expected["ratePolicyIds"] = json!([POLICY]);
    let stub = serving(vec![
        answer("200 OK", "", &first.to_string()),
        answer("200 OK", "", &second.to_string()),
        answer("200 OK", "", &policies.to_string()),
        stored(1, &[expected]),
    ]);
    let routes = json!([{
        "methods": ["GET"], "pathPattern": "/a", "service": "users",
        "upstream": "main", "ratePolicies": ["slow"],
    }]);

    let outcome = register(&settings(&stub), &file(&routes), QUICK).await;

    assert_eq!(outcome.unwrap(), Registered::Before);
    let requests = stub.requests();
    assert!(requests[0].starts_with("GET /api/upstreams?limit=100 "));
    assert!(requests[1].starts_with("GET /api/upstreams?limit=100&after=a%2Fb "));
    assert!(requests[2].starts_with("GET /api/rate-policies?limit=100 "));
}

#[tokio::test]
async fn an_upstream_of_another_service_is_unknown() {
    let page = json!({"items": [{"id": UPSTREAM, "name": "main", "catalogService": "notes"}]});
    let stub = serving(vec![answer("200 OK", "", &page.to_string())]);
    let mut named = route("/a");
    named.as_object_mut().unwrap().remove("upstreamId");
    named["upstream"] = json!("main");

    let outcome = register(&settings(&stub), &file(&json!([named])), QUICK).await;

    assert_eq!(
        outcome.unwrap_err().to_string(),
        "there is no upstream \"main\" of the service users"
    );
}

#[tokio::test]
async fn equal_routes_are_not_written_whatever_their_order_and_defaults() {
    let mut both = stored_route("/b");
    both["methods"] = json!(["GET", "POST"]);
    let mut post = stored_route("/a");
    post["methods"] = json!(["POST"]);
    let stub = serving(vec![stored(1, &[both, post, stored_route("/a")])]);
    let mut declared_both = route("/b");
    declared_both["methods"] = json!(["POST", "GET", "POST"]);
    let mut declared_post = route("/a");
    declared_post["methods"] = json!(["POST"]);
    let declared = json!([route("/a"), declared_post, declared_both]);

    let outcome = register(&settings(&stub), &file(&declared), QUICK).await;

    assert_eq!(outcome.unwrap(), Registered::Before);
    assert_eq!(stub.requests().len(), 1);
}

#[tokio::test]
async fn a_set_that_changed_in_between_is_read_again() {
    let (outcome, requests) = one_route(vec![
        stored(1, &[]),
        stale(),
        stored(2, &[]),
        written("200 OK", COMPLETE),
    ])
    .await;

    assert_eq!(outcome.unwrap(), Registered::Now);
    assert_eq!(requests, [GET, PUT, GET, PUT]);
}

#[tokio::test]
async fn a_set_that_always_changes_is_given_up() {
    let round = [stored(1, &[]), stale()];
    let (outcome, requests) = one_route(round.iter().cycle().take(20).cloned().collect()).await;

    assert!(matches!(outcome, Err(RegisterError::Contended)));
    assert_eq!(requests.len(), 10);
}

#[rstest]
#[case::pending("202 Accepted", "iam-policy-version: 7\r\n")]
#[case::bounded("200 OK", "iam-policy-version: 7\r\niam-propagation: bounded\r\n")]
#[case::not_fenced("200 OK", "iam-policy-version: 7\r\n")]
#[tokio::test]
async fn a_write_without_a_complete_propagation_is_no_success(
    #[case] status: &str,
    #[case] headers: &str,
) {
    let (outcome, requests) = one_route(vec![stored(1, &[]), written(status, headers)]).await;

    assert!(matches!(outcome, Err(RegisterError::Unconfirmed)));
    assert_eq!(requests, [GET, PUT]);
}

/// What the server does after a first write, and whether the routes count as registered.
#[rstest]
#[case::stored_by_somebody_else(vec![stale(), stored(2, &[stored_route("/a")])], Some(Registered::Before))]
#[case::nothing_to_change(vec![written("200 OK", "")], Some(Registered::Before))]
#[case::lost_but_stored(vec![lost(), stored(2, &[stored_route("/a")])], None)]
#[case::lost_and_not_stored(
    vec![lost(), stored(1, &[]), written("200 OK", COMPLETE)],
    Some(Registered::Now)
)]
#[case::lost_and_stored_late(
    vec![lost(), stored(1, &[]), stale(), stored(2, &[stored_route("/a")])],
    None
)]
#[case::lost_and_then_nothing_to_change(
    vec![lost(), stored(1, &[]), written("200 OK", "")],
    None
)]
#[tokio::test]
async fn routes_of_a_write_whose_answer_was_lost_are_not_confirmed(
    #[case] after: Vec<String>,
    #[case] expected: Option<Registered>,
) {
    let mut answers = vec![stored(1, &[])];
    answers.extend(after);

    let (outcome, _requests) = one_route(answers).await;

    match expected {
        Some(registered) => assert_eq!(outcome.unwrap(), registered),
        None => assert!(matches!(outcome, Err(RegisterError::Unconfirmed))),
    }
}

#[tokio::test]
async fn a_refusal_ends_the_run_at_once_with_its_reason() {
    let problem = json!({
        "detail": "No\nright.",
        "violations": [{"propertyPath": "routes[0].service", "message": "Unknown.", "code": "x"}],
    });
    let (outcome, requests) = one_route(vec![
        stored(1, &[]),
        answer("403 Forbidden", "", &problem.to_string()),
        stored(1, &[]),
    ])
    .await;

    let error = outcome.unwrap_err();
    assert!(matches!(
        error,
        RegisterError::Refused {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));
    assert_eq!(
        error.to_string(),
        "PUT /api/route-configurations/api.example.test was refused with 403 Forbidden: \
         No right.; routes[0].service: Unknown."
    );
    assert_eq!(requests, [GET, PUT]);
}

#[tokio::test]
async fn a_server_error_and_a_closed_connection_are_tried_again() {
    let (outcome, requests) = one_route(vec![
        answer("503 Service Unavailable", "", ""),
        lost(),
        stored(1, &[stored_route("/a")]),
    ])
    .await;

    assert_eq!(outcome.unwrap(), Registered::Before);
    assert_eq!(requests, [GET, GET, GET]);
}

#[tokio::test]
async fn the_attempts_end_and_the_last_reason_is_named() {
    let stub = serving(vec![answer("500 Internal Server Error", "", "")]);
    let once = Patience {
        total: Duration::from_millis(500),
        pause: Duration::from_secs(5),
        ..QUICK
    };

    let outcome = register(&settings(&stub), &file(&json!([])), once).await;

    assert_eq!(
        outcome.unwrap_err().to_string(),
        "gave up after 500ms: GET /api/route-configurations/api.example.test was answered with \
         500 Internal Server Error"
    );
}

#[rstest]
#[case::no_json(answer("200 OK", "etag: \"1\"\r\n", "routes"))]
#[case::no_version(answer("200 OK", "", r#"{"routes":[]}"#))]
#[case::own_route_with_an_unknown_field(stored(1, &[json!({"service": "users", "added": 1})]))]
#[case::own_route_without_a_uuid(stored(1, &[json!({
    "service": "users", "methods": ["GET"], "pathPattern": "/a", "upstreamId": "x",
})]))]
#[tokio::test]
async fn an_answer_of_another_form_ends_the_run(#[case] unknown: String) {
    let (outcome, requests) = one_route(vec![unknown]).await;

    assert_eq!(
        outcome.unwrap_err().to_string(),
        "the answer to GET /api/route-configurations/api.example.test has an unknown form"
    );
    assert_eq!(requests, [GET]);
}

#[rstest]
#[case::missing(None)]
#[case::no_header_value(Some("s3cret\ntoken"))]
#[tokio::test]
async fn a_token_that_cannot_be_used_ends_the_run_and_is_not_shown(#[case] token: Option<&str>) {
    let stub = serving(Vec::new());
    match token {
        Some(text) => std::fs::write(&stub.token_file, text).unwrap(),
        None => std::fs::remove_file(&stub.token_file).unwrap(),
    }

    let error = register(&settings(&stub), &file(&json!([])), QUICK)
        .await
        .unwrap_err();

    assert!(matches!(error, RegisterError::Token(_)));
    assert!(!format!("{error} {error:?}").contains("s3cret"));
}

#[tokio::test]
async fn the_token_is_read_again_for_each_request() {
    let stub = serving(vec![
        answer("503 Service Unavailable", "", ""),
        stored(1, &[]),
    ]);
    let patience = Patience {
        pause: Duration::from_secs(1),
        ..QUICK
    };
    let settings = settings(&stub);
    let declared = file(&json!([]));

    let (outcome, ()) = tokio::join!(register(&settings, &declared, patience), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::write(&stub.token_file, "second").unwrap();
    });

    assert_eq!(outcome.unwrap(), Registered::Before);
    let requests = stub.requests();
    assert!(requests[0].contains(&format!("authorization: Bearer {TOKEN}\r\n")));
    assert!(requests[1].contains("authorization: Bearer second\r\n"));
}

#[test]
fn a_release_is_given_up_well_before_its_job_is_stopped() {
    assert!(RELEASE.total <= Duration::from_secs(200));
    assert!(RELEASE.pause + RELEASE.read + RELEASE.write < RELEASE.total);
}
