//! The route files of User service (`deploy/routes`) through the pipeline: a request without a token
//! passes on the operations that the owner opened and gets 401 on every other one, and a page of
//! the CRM can finish a social sign-in while no other site can read its answer.

use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::header::ORIGIN;
use axum::http::{Method, Request, StatusCode};
use axum::response::Response;
use iam_domain::{
    CorsDraft, HttpMethod, PolicyVersion, RouteFlag, RouteFlags, RouteState, UpstreamState,
};
use rstest::rstest;
use serde_json::Value;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;

use super::{Gateway, gateway_over, send};

const CALLBACK: &str = "/api/auth/social/github/callback?code=a&state=b";

/// Every operation of User service that needs no token at the gateway.
const OPEN: [&str; 20] = [
    "DELETE /api/users/{id}/avatar",
    "GET /api/auth/social/{provider}",
    "GET /api/auth/social/{provider}/callback",
    "GET /api/health",
    "GET /version.json",
    "PATCH /api/users/confirm",
    "POST /api/graphql",
    "POST /api/oauth/token",
    "POST /api/passkeys/signin/complete",
    "POST /api/passkeys/signin/options",
    "POST /api/passkeys/signup/complete",
    "POST /api/passkeys/signup/options",
    "POST /api/reset-password",
    "POST /api/reset-password/confirm",
    "POST /api/signin",
    "POST /api/signin/2fa",
    "POST /api/signout",
    "POST /api/token",
    "POST /api/users",
    "POST /api/users/{id}/avatar",
];

/// The host and the routes of the file of `environment`.
fn file(environment: &str) -> (String, Vec<Value>) {
    let path = format!(
        "{}/../../deploy/routes/{environment}/user-service.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let document: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    (
        text(&document["host"]),
        document["routes"].as_array().unwrap().clone(),
    )
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn texts(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(text).collect()
}

fn methods(value: &Value) -> Vec<HttpMethod> {
    texts(value)
        .iter()
        .map(|method| HttpMethod::parse(method).unwrap())
        .collect()
}

/// A gateway that serves `routes` on `host`, with an upstream that gets the credentials.
fn serving(host: &str, routes: &[Value]) -> Gateway {
    let mut rng = TestRng::from_env();
    let upstream = UpstreamState::of(
        upstream_forwarding(&mut rng, "user-service", "user-service", true).parts(),
    );
    let mut snapshot =
        GatewaySnapshot::at(PolicyVersion::new(7).unwrap()).with_upstream(upstream.clone());
    for entry in routes {
        let mut draft = route_draft(
            host,
            entry["pathPattern"].as_str().unwrap(),
            &methods(&entry["methods"]),
            "user-service",
            upstream.id,
        );
        draft.flags =
            RouteFlags::default().with(RouteFlag::Anonymous, entry["anonymous"].as_bool().unwrap());
        draft.cors = entry.get("cors").map(|cors| CorsDraft {
            origins: texts(&cors["origins"]),
            methods: methods(&cors["methods"]),
            headers: texts(&cors["headers"]),
            allow_credentials: cors["allowCredentials"].as_bool().unwrap(),
            max_age_seconds: cors["maxAgeSeconds"].as_u64().unwrap().try_into().unwrap(),
        });
        snapshot = snapshot.with_route(RouteState::of(route(&mut rng, &draft).parts()));
    }
    gateway_over(CountingPolicyView::serving(snapshot), false)
}

fn request(host: &str, method: &str, path: &str, origin: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host);
    if let Some(origin) = origin {
        builder = builder.header(ORIGIN, origin);
    }
    builder.body(Body::empty()).unwrap()
}

fn allowed_origin(response: &Response) -> Option<&str> {
    response
        .headers()
        .get("access-control-allow-origin")
        .map(|value| value.to_str().unwrap())
}

#[rstest]
#[case("test")]
#[case("prod")]
#[tokio::test]
async fn without_a_token_only_the_operations_that_the_owner_opened_pass(#[case] environment: &str) {
    let (host, routes) = file(environment);
    let gateway = serving(&host, &routes);
    let mut open = BTreeSet::new();

    for entry in &routes {
        let pattern = text(&entry["pathPattern"]);
        let path = pattern.replace(['{', '}'], "");
        for method in texts(&entry["methods"]) {
            let response = send(&gateway, request(&host, &method, &path, None)).await;
            if response.status() == StatusCode::OK {
                open.insert(format!("{method} {pattern}"));
            } else {
                assert_eq!(
                    response.status(),
                    StatusCode::UNAUTHORIZED,
                    "{method} {pattern}"
                );
            }
        }
    }

    assert_eq!(open, BTreeSet::from(OPEN.map(str::to_owned)));
    assert_eq!(gateway.forwarder.seen().len(), OPEN.len());
}

#[rstest]
#[case::another_method("POST", "/api/auth/social/github", StatusCode::NOT_FOUND)]
#[case::another_method_of_the_callback(
    "POST",
    "/api/auth/social/github/callback",
    StatusCode::NOT_FOUND
)]
#[case::below_the_callback("GET", "/api/auth/social/github/callback/more", StatusCode::NOT_FOUND)]
#[case::beside_the_callback("GET", "/api/auth/social/github/other", StatusCode::NOT_FOUND)]
#[case::the_link_of_an_account(
    "POST",
    "/api/social-identities/github/link",
    StatusCode::UNAUTHORIZED
)]
#[case::the_authorization_server("GET", "/api/oauth/authorize", StatusCode::UNAUTHORIZED)]
#[case::a_picture("GET", "/api/avatars/key", StatusCode::UNAUTHORIZED)]
#[tokio::test]
async fn nothing_beside_the_two_routes_of_the_social_sign_in_is_open(
    #[values("test", "prod")] environment: &str,
    #[case] method: &str,
    #[case] path: &str,
    #[case] status: StatusCode,
) {
    let (host, routes) = file(environment);
    let gateway = serving(&host, &routes);

    let response = send(&gateway, request(&host, method, path, None)).await;

    assert_eq!(response.status(), status);
    assert_eq!(gateway.forwarder.seen(), []);
}

#[rstest]
#[case("test", "https://app.vilnacrmtest.com", "https://vilnacrmtest.com")]
#[case("prod", "https://app.vilnacrm.com", "https://vilnacrm.com")]
#[tokio::test]
async fn only_a_page_of_the_crm_can_read_the_answer_of_the_social_callback(
    #[case] environment: &str,
    #[case] crm: &str,
    #[case] website: &str,
) {
    let (host, routes) = file(environment);
    let gateway = serving(&host, &routes);

    let response = send(&gateway, request(&host, "GET", CALLBACK, Some(crm))).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(allowed_origin(&response), Some(crm));
    assert_eq!(
        response.headers()["access-control-allow-credentials"],
        "true"
    );
    assert_eq!(gateway.forwarder.seen()[0].uri, CALLBACK);

    for origin in [website, "https://evil.example.test", "null"] {
        let response = send(&gateway, request(&host, "GET", CALLBACK, Some(origin))).await;
        assert_eq!(allowed_origin(&response), None, "{origin}");
    }
    let start = request(&host, "GET", "/api/auth/social/github", Some(crm));
    assert_eq!(allowed_origin(&send(&gateway, start).await), None);
}

#[rstest]
#[case::the_crm(CALLBACK, "https://app.vilnacrm.com", "GET", StatusCode::NO_CONTENT)]
#[case::another_method(CALLBACK, "https://app.vilnacrm.com", "POST", StatusCode::NOT_FOUND)]
#[case::the_website(CALLBACK, "https://vilnacrm.com", "GET", StatusCode::FORBIDDEN)]
#[case::the_start(
    "/api/auth/social/github",
    "https://app.vilnacrm.com",
    "GET",
    StatusCode::FORBIDDEN
)]
#[tokio::test]
async fn a_preflight_passes_for_the_callback_from_the_crm_only(
    #[case] path: &str,
    #[case] origin: &str,
    #[case] method: &str,
    #[case] status: StatusCode,
) {
    let (host, routes) = file("prod");
    let gateway = serving(&host, &routes);
    let mut preflight = request(&host, Method::OPTIONS.as_str(), path, Some(origin));
    preflight
        .headers_mut()
        .insert("access-control-request-method", method.parse().unwrap());

    let response = send(&gateway, preflight).await;

    assert_eq!(response.status(), status);
    assert_eq!(gateway.forwarder.seen(), []);
}
