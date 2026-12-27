use axum::http::Request;
use iam_domain::{RouteFlag, RouteFlags, RouteState};
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;

use super::*;

fn parts(mark: impl Into<Option<Mark>>) -> Parts {
    let mut parts = Request::new(()).into_parts().0;
    if let Some(mark) = mark.into() {
        parts.extensions.insert(mark);
    }
    parts
}

/// The shadow token of the verification workflow.
const VERIFY: Mark = Mark::Test(TestRequest {
    canary: true,
    qa: false,
});
/// The synthetic token of the QA agents.
const QA: Mark = Mark::Test(TestRequest {
    canary: false,
    qa: true,
});

fn target(federated: bool) -> UpstreamTarget {
    let mut rng = TestRng::from_env();
    let users = iam_domain::UpstreamState::of(
        test_support::upstream::upstream(&mut rng, "users", "users").parts(),
    );
    let mut draft = route_draft(
        "api.example.test",
        "/graphql",
        &[HttpMethod::Post],
        if federated { "federation" } else { "users" },
        users.id,
    );
    let none = RouteFlags::default();
    draft.flags = none
        .with(RouteFlag::Graphql, federated)
        .with(RouteFlag::Federated, federated);
    super::super::target_of(&users, &RouteState::of(route(&mut rng, &draft).parts()))
}

#[test]
fn only_a_token_that_is_not_accepted_is_refused() {
    assert!(token(None, &parts(None)).is_ok());
    assert!(token(None, &parts(Mark::Visitor)).is_ok());
    assert!(token(None, &parts(VERIFY)).is_ok());
    assert_eq!(token(None, &parts(Mark::Refused)), Err(Refusal::TestToken));
}

#[test]
fn a_graphql_socket_takes_no_token() {
    assert!(socket(&parts(Mark::Visitor)).is_ok());
    assert_eq!(socket(&parts(QA)), Err(Refusal::SyntheticTenant));
    assert_eq!(
        socket(&parts(VERIFY)),
        Err(Refusal::Failed(ForwardError::NoEndpoint))
    );
}

#[test]
fn a_shadow_request_goes_to_the_new_version_and_never_through_the_router() {
    let stable = target(false);

    let canary = destination(&parts(VERIFY), stable.clone()).unwrap();

    assert_eq!(canary, stable.clone().into_canary());
    assert_ne!(canary, stable);
    assert_eq!(destination(&parts(QA), stable.clone()).unwrap(), stable);
    assert_eq!(destination(&parts(None), stable.clone()).unwrap(), stable);
    assert_eq!(
        destination(&parts(VERIFY), target(true)),
        Err(Refusal::Failed(ForwardError::NoEndpoint))
    );
    assert!(destination(&parts(None), target(true)).is_ok());
}

#[test]
fn an_answer_names_no_header_of_the_platform_and_a_test_answer_is_not_stored() {
    for (mark, stored) in [
        (Mark::Visitor, "max-age=60"),
        (Mark::Refused, "no-store"),
        (Mark::Test(TestRequest::default()), "no-store"),
    ] {
        let mut response = StatusCode::OK.into_response();
        let headers = response.headers_mut();
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=60"));
        headers.insert("x-vilna-variant", HeaderValue::from_static("b"));
        headers.insert("x-other", HeaderValue::from_static("kept"));

        seal(&mut response, mark);

        assert_eq!(response.headers()[CACHE_CONTROL], stored);
        assert!(!response.headers().contains_key("x-vilna-variant"));
        assert_eq!(response.headers()["x-other"], "kept");
    }
}
