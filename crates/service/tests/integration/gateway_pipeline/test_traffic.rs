//! Test traffic (ADR 0042) through the pipeline: the tokens, the headers, the new version and the
//! writes of the QA agents.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, UPGRADE};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_domain::{
    AssignmentScope, AssignmentState, CompiledRoleSet, ForwardError, GrantStatus, HttpMethod,
    IamGatewaySeed, PermissionGrant, PolicyVersion, RoleId, RouteFlag, RouteFlags, RouteState,
    ServiceName, SubjectRef, UpstreamForwarder, UpstreamState, UpstreamTarget,
};
use rstest::rstest;
use service::bootstrap::gateway::pipeline::{
    TYPE_SYNTHETIC_TENANT_REQUIRED, TYPE_TEST_TOKEN_REJECTED, router,
};
use service::bootstrap::gateway::test_traffic::TestTraffic;
use sha2::{Digest as _, Sha256};
use shared_domain::Uuid;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream;
use tower::ServiceExt as _;

use super::{GOOD, HOST, OTHER, OTHER_USER, ROLE, USER, assembled, entry, problem_type};

/// A token of the verification workflow.
pub(crate) const VERIFY: &str = "the-shadow-token-of-verify";
/// The synthetic token of the QA agents.
pub(crate) const QA: &str = "the-synthetic-token-of-qa";
/// The shadow token of the QA agents.
const QA_SHADOW: &str = "the-shadow-token-of-qa";
const SHADOW: &str = "x-vilna-shadow";
const SYNTHETIC: &str = "x-vilna-synthetic";

fn digest(token: &str) -> String {
    let bytes = Sha256::digest(token.as_bytes());
    let digits: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    digits.concat()
}

/// The three tokens, and [`USER`] as the synthetic account of `users` and, by mistake, of IAM.
pub(crate) fn accepted() -> Arc<TestTraffic> {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!("pipeline-test-traffic-{}-{number}.json", std::process::id());
    let file: PathBuf = std::env::temp_dir().join(name);
    let document = serde_json::json!({
        "tokens": {
            "verify-shadow": {"current": digest(VERIFY)},
            "qa-agents-shadow": {"current": digest(QA_SHADOW)},
            "qa-agents-synthetic": {"current": digest(QA)},
        },
        "syntheticAccounts": {
            "users": [format!("user:{USER}")],
            "iam": [format!("user:{USER}")],
            "federation": [format!("user:{USER}")],
        },
    });
    std::fs::write(&file, document.to_string()).unwrap();
    let traffic = TestTraffic::from_file(Some(&file));
    std::fs::remove_file(&file).unwrap();
    traffic
}

/// What reached an upstream: the Service and the headers.
#[derive(Debug, Default)]
struct Recorder(Mutex<Vec<(String, HeaderMap)>>);

#[async_trait::async_trait]
impl UpstreamForwarder for Recorder {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        target: UpstreamTarget,
        request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((target.service().service.clone(), request.headers().clone()));
        let mut response = StatusCode::OK.into_response();
        let headers = response.headers_mut();
        headers.insert(CACHE_CONTROL, "max-age=60".parse().unwrap());
        headers.insert("cdn-cache-control", "max-age=60".parse().unwrap());
        headers.insert("x-vilna-shadow-verified", "1".parse().unwrap());
        Ok(response)
    }
}

impl Recorder {
    fn seen(&self) -> Vec<(String, HeaderMap)> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Both users may read and write a user and write to IAM; the sign-in is anonymous.
fn snapshot() -> GatewaySnapshot {
    let mut rng = TestRng::from_env();
    let users = UpstreamState::of(upstream(&mut rng, "users", "users").parts());
    let iam = UpstreamState::of(upstream(&mut rng, IamGatewaySeed::UPSTREAM_NAME, "iam").parts());
    let methods = [
        HttpMethod::Get,
        HttpMethod::Head,
        HttpMethod::Options,
        HttpMethod::Put,
        HttpMethod::Delete,
    ];
    let user = route_draft(HOST, "/api/users/{id}", &methods, "users", users.id);
    let mut sign_in = route_draft(HOST, "/api/signin", &[HttpMethod::Post], "users", users.id);
    sign_in.flags = RouteFlags::default().with(RouteFlag::Anonymous, true);
    let mut graph = route_draft(HOST, "/graph", &[HttpMethod::Post], "federation", users.id);
    graph.flags = RouteFlags::default()
        .with(RouteFlag::Anonymous, true)
        .with(RouteFlag::Graphql, true)
        .with(RouteFlag::Federated, true);
    let roles = route_draft(HOST, "/api/roles", &[HttpMethod::Post], "iam", iam.id);
    let user_keys = ["GET", "HEAD", "OPTIONS", "PUT", "DELETE"]
        .map(|method| format!("rest:users:{method} /api/users/{{}}"));
    let role_key = "rest:iam:POST /api/roles".to_owned();
    let granted = CompiledRoleSet::compile(
        user_keys
            .iter()
            .chain([&role_key])
            .map(|key| (PermissionGrant::parse(key).unwrap(), GrantStatus::Active)),
    );
    let role = RoleId::parse(ROLE).unwrap();
    let base = GatewaySnapshot::at(PolicyVersion::new(7).unwrap())
        .with_upstream(users)
        .with_upstream(iam)
        .with_route(RouteState::of(route(&mut rng, &user).parts()))
        .with_route(RouteState::of(route(&mut rng, &sign_in).parts()))
        .with_route(RouteState::of(route(&mut rng, &roles).parts()))
        .with_route(RouteState::of(route(&mut rng, &graph).parts()))
        .with_catalogue(
            ServiceName::new("users").unwrap(),
            user_keys.iter().map(|key| entry(key)).collect(),
        )
        .with_catalogue(ServiceName::new("iam").unwrap(), vec![entry(&role_key)])
        .with_role_set(role, granted);
    [USER, OTHER_USER].into_iter().fold(base, |snapshot, user| {
        snapshot.with_assignments(
            SubjectRef::user(Uuid::parse(user).unwrap()),
            vec![AssignmentState {
                role,
                scope: AssignmentScope::Global,
                expires_at_micros: None,
            }],
        )
    })
}

fn gateway() -> (Router, Arc<Recorder>) {
    let view = Arc::new(CountingPolicyView::serving(snapshot()));
    let recorder = Arc::new(Recorder::default());
    let (pipeline, _boot, _freshness) = assembled(&view, Arc::<Recorder>::clone(&recorder));
    (router(pipeline.with_test_traffic(accepted())), recorder)
}

fn request(
    method: &Method,
    path: &str,
    token: Option<&str>,
    headers: &[(&str, &str)],
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", HOST);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn a_shadow_token_opens_the_new_version_and_no_header_of_the_platform_passes() {
    let (router, recorder) = gateway();
    let forged = [
        ("x-vilna-variant", "b"),
        ("x_vilna_shadow_verified", "1"),
        ("x-other", "kept"),
    ];
    for (header, token, service) in [
        (SHADOW, VERIFY, "users-service-canary"),
        (SHADOW, QA_SHADOW, "users-service-canary"),
        (SYNTHETIC, QA, "users-service"),
        (SHADOW, "", "users-service"),
        ("x_vilna_shadow", "made-up", "users-service"),
    ] {
        let mut headers = forged.to_vec();
        headers.push((header, token));
        let sent = request(&Method::GET, "/api/users/1", Some(GOOD), &headers);

        let response = router.clone().oneshot(sent).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK, "{header}");
        assert!(!response.headers().contains_key("x-vilna-shadow-verified"));
        let visitor = token.is_empty() || header.contains('_');
        let cached = if visitor { "max-age=60" } else { "no-store" };
        assert_eq!(response.headers()[CACHE_CONTROL], cached, "{header}");
        let edge = response.headers().contains_key("cdn-cache-control");
        assert_eq!(edge, visitor, "{header}");
        let seen = recorder.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, service);
        assert_eq!(seen[0].1["x-other"], "kept");
        assert!(
            seen[0]
                .1
                .keys()
                .all(|name| !name.as_str().replace('_', "-").starts_with("x-vilna-")),
            "{header}"
        );
    }
}

#[rstest]
#[case::wrong(&[(SHADOW, "made-up")])]
#[case::wrong_synthetic(&[(SYNTHETIC, "made-up")])]
#[case::of_the_other_class(&[(SYNTHETIC, VERIFY)])]
#[case::one_wrong_beside_a_right_one(&[(SHADOW, VERIFY), (SYNTHETIC, "made-up")])]
#[tokio::test]
async fn a_wrong_token_is_a_403_on_every_path_and_reaches_no_upstream(
    #[case] headers: &[(&str, &str)],
) {
    let (router, recorder) = gateway();
    for path in ["/api/users/1", "/nothing"] {
        let sent = request(&Method::GET, path, Some(GOOD), headers);

        let response = router.clone().oneshot(sent).await.unwrap();

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        assert_eq!(problem_type(response).await, TYPE_TEST_TOKEN_REJECTED);
    }
    assert_eq!(recorder.seen().len(), 0);
}

const USER_PATH: &str = "/api/users/1";

#[rstest]
#[case::synthetic_account(&Method::PUT, Some(GOOD), (SYNTHETIC, QA), true)]
#[case::synthetic_account_on_the_new_version(&Method::DELETE, Some(GOOD), (SHADOW, QA_SHADOW), true)]
#[case::another_account(&Method::DELETE, Some(OTHER), (SYNTHETIC, QA), false)]
#[case::another_account_on_the_new_version(&Method::PUT, Some(OTHER), (SHADOW, QA_SHADOW), false)]
#[case::another_account_reads(&Method::GET, Some(OTHER), (SYNTHETIC, QA), true)]
#[case::another_account_asks_for_the_head(&Method::HEAD, Some(OTHER), (SYNTHETIC, QA), true)]
#[case::another_account_asks_for_the_options(&Method::OPTIONS, Some(OTHER), (SYNTHETIC, QA), true)]
#[case::verify_is_no_qa_agent(&Method::PUT, Some(OTHER), (SHADOW, VERIFY), true)]
#[tokio::test]
async fn the_qa_agents_write_to_a_synthetic_tenant_only(
    #[case] method: &Method,
    #[case] account: Option<&str>,
    #[case] test: (&str, &str),
    #[case] passes: bool,
) {
    write(request(method, USER_PATH, account, &[test]), passes).await;
}

#[rstest]
#[case::nobody("/api/signin", None)]
#[case::iam_has_no_synthetic_tenant("/api/roles", Some(GOOD))]
#[case::federation_reaches_every_service("/graph", Some(GOOD))]
#[tokio::test]
async fn the_qa_agents_never_write_without_an_account_to_iam_or_through_federation(
    #[case] path: &str,
    #[case] account: Option<&str>,
) {
    let sent = request(&Method::POST, path, account, &[(SYNTHETIC, QA)]);
    write(sent, false).await;
}

/// Sends the request: it reaches the service when it `passes`, and is a 403 otherwise.
async fn write(sent: Request<Body>, passes: bool) {
    let (router, recorder) = gateway();

    let response = router.oneshot(sent).await.unwrap();

    assert_eq!(response.status() == StatusCode::OK, passes);
    assert_eq!(recorder.seen().len(), usize::from(passes));
    if !passes {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(problem_type(response).await, TYPE_SYNTHETIC_TENANT_REQUIRED);
    }
}

#[tokio::test]
async fn an_upgrade_counts_as_a_write_of_the_qa_agents() {
    let (router, recorder) = gateway();
    let headers = [(SYNTHETIC, QA), (UPGRADE.as_str(), "websocket")];
    for (token, status) in [(OTHER, StatusCode::FORBIDDEN), (GOOD, StatusCode::OK)] {
        let sent = request(&Method::GET, USER_PATH, Some(token), &headers);

        let response = router.clone().oneshot(sent).await.unwrap();

        assert_eq!(response.status(), status);
    }
    assert_eq!(recorder.seen().len(), 1);
}

#[tokio::test]
async fn visitors_of_an_anonymous_route_are_not_affected() {
    let (router, recorder) = gateway();

    let response = router
        .oneshot(request(&Method::POST, "/api/signin", None, &[]))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], "max-age=60");
    assert_eq!(recorder.seen()[0].0, "users-service");
}
