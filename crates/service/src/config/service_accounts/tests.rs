use iam_domain::{
    ActorRef, CorsDraft, EnforcementMode, HttpMethod, RetryPolicy, RouteDraft, RouteFields,
    RouteFlags, RouteReview, ServiceName, UpstreamId,
};
use rstest::rstest;

use super::super::tests::valid;
use crate::cli::ServiceAccountArgs;
use crate::config::Config;

const USERS: &str = "system:serviceaccount:users:route-register";

/// The configuration, or the first problem as `variable: reason`.
fn configured(audience: Option<&str>, allowlist: Option<&str>) -> Result<Config, String> {
    reviewed(audience, allowlist, None)
}

/// The configuration with the reviewed routes `routes`.
fn reviewed(
    audience: Option<&str>,
    allowlist: Option<&str>,
    routes: Option<&str>,
) -> Result<Config, String> {
    let mut args = valid();
    args.service_accounts = ServiceAccountArgs {
        audience: audience.map(str::to_owned),
        allowlist: allowlist.map(str::to_owned),
        routes: routes.map(str::to_owned),
    };
    Config::from_args(args).map_err(|errors| {
        let problems: Vec<String> = errors
            .problems()
            .iter()
            .map(|problem| format!("{}: {}", problem.variable, problem.reason))
            .collect();
        problems.join("; ")
    })
}

#[rstest]
#[case(None, None)]
#[case(Some(""), Some(" "))]
fn no_service_account_is_trusted_by_default(
    #[case] audience: Option<&str>,
    #[case] allowlist: Option<&str>,
) {
    let config = configured(audience, allowlist).unwrap();

    assert_eq!(config.service_accounts, None);
}

#[test]
fn a_list_names_the_accounts_and_their_principals() {
    let list = format!("users={USERS}, notes=system:serviceaccount:notes:route-register");

    let trust = configured(Some(" iam-control "), Some(&list))
        .unwrap()
        .service_accounts
        .unwrap();

    assert_eq!(trust.audience(), "iam-control");
    assert_eq!(trust.principal_of(USERS).unwrap().as_str(), "users");
    assert_eq!(
        trust
            .principal_of("system:serviceaccount:notes:route-register")
            .unwrap()
            .as_str(),
        "notes"
    );
}

#[test]
fn one_variable_needs_the_other() {
    assert_eq!(
        configured(Some("iam-control"), None).unwrap_err(),
        "SERVICE_ACCOUNT_ALLOWLIST: is required when SERVICE_ACCOUNT_AUDIENCE is set"
    );
    assert_eq!(
        configured(None, Some(&format!("users={USERS}"))).unwrap_err(),
        "SERVICE_ACCOUNT_AUDIENCE: is required when SERVICE_ACCOUNT_ALLOWLIST is set"
    );
}

#[test]
fn an_unusable_list_is_a_problem() {
    let twice = format!("users={USERS},notes={USERS}");
    let trailing = format!("users={USERS},");

    assert_eq!(
        configured(Some("iam-control"), Some(&twice)).unwrap_err(),
        format!("SERVICE_ACCOUNT_ALLOWLIST: \"{USERS}\" is named twice")
    );
    assert!(
        configured(Some("iam-control"), Some(&trailing))
            .unwrap_err()
            .starts_with("SERVICE_ACCOUNT_ALLOWLIST: ")
    );
}

const ROUTES: &str = r#"{"users": {
    "hosts": ["api.example.test"],
    "pathPrefixes": ["/api/users"],
    "anonymous": ["POST /api/users"],
    "origins": ["https://app.example.test"],
    "upstream": {"service": "users-web", "port": 8080, "forwardCredentials": true}
}}"#;

#[test]
fn the_reviewed_routes_name_the_upstream_of_each_principal() {
    let list = format!("users={USERS}");

    let config = reviewed(Some("iam-control"), Some(&list), Some(ROUTES)).unwrap();

    let upstreams: Vec<_> = config.route_review.upstreams().collect();
    let [upstream] = upstreams.as_slice() else {
        panic!("one upstream expected: {upstreams:?}");
    };
    assert_eq!(upstream.name().as_str(), "users");
    assert_eq!(upstream.settings().namespace(), "users");
    assert_eq!(upstream.settings().service_name(), "users-web");
    assert_eq!(upstream.settings().port(), 8080);
    assert!(upstream.settings().forward_credentials());
}

#[test]
fn no_list_reviews_nobody_and_an_absent_entry_admits_no_route() {
    let list = format!("users={USERS}");
    let actor = ActorRef::Service(ServiceName::new("users").unwrap());
    let nobody = configured(None, None).unwrap().route_review;
    let unlisted = reviewed(Some("iam-control"), Some(&list), Some(" "))
        .unwrap()
        .route_review;

    assert_eq!(nobody, RouteReview::default());
    assert!(nobody.admits(&actor, None, &route()));
    assert!(!unlisted.admits(&actor, None, &route()));
}

#[test]
fn the_origins_of_an_operation_are_read_from_the_list() {
    let list = format!("users={USERS}");
    let actor = ActorRef::Service(ServiceName::new("users").unwrap());
    let routes = ROUTES.replace(
        r#""upstream""#,
        r#""operationOrigins": {"GET /api/users": ["https://example.test"]}, "upstream""#,
    );
    let mut draft = draft();
    draft.cors = Some(CorsDraft {
        origins: vec!["https://example.test".to_owned()],
        methods: vec![HttpMethod::Get],
        headers: Vec::new(),
        allow_credentials: false,
        max_age_seconds: 60,
    });
    let route = RouteFields::new(&draft).unwrap();

    for (routes, admitted) in [(ROUTES, false), (routes.as_str(), true)] {
        let config = reviewed(Some("iam-control"), Some(&list), Some(routes)).unwrap();
        assert_eq!(config.route_review.admits(&actor, None, &route), admitted);
    }
}

/// Any valid route of the service `users`.
fn route() -> RouteFields {
    RouteFields::new(&draft()).unwrap()
}

fn draft() -> RouteDraft {
    RouteDraft {
        host: "api.example.test".to_owned(),
        methods: vec![HttpMethod::Get],
        path_pattern: "/api/users".to_owned(),
        service: "users".to_owned(),
        upstream_id: UpstreamId::parse("5b2e9c1a-7d3f-4a6b-8c0d-1e2f3a4b5c6d").unwrap(),
        flags: RouteFlags::default(),
        enforcement: EnforcementMode::Enforce,
        body_limit: 1_024,
        request_timeout_ms: 1_000,
        idle_timeout_ms: 1_000,
        retry: RetryPolicy::None,
        rate_policies: Vec::new(),
        cors: None,
    }
}

#[rstest]
#[case("[]", "is no reviewed list: ")]
#[case(r#"{"users": {"hosts": []}}"#, "is no reviewed list: missing field")]
#[case(
    r#"{"users": {"hosts": [], "pathPrefixes": [], "paths": []}}"#,
    "is no reviewed list: unknown field `paths`"
)]
#[case(
    r#"{"notes": {"hosts": ["a.test"], "pathPrefixes": ["/a"], "upstream": {"service": "a", "port": 1}}}"#,
    "\"notes\" is no principal of the allow-list"
)]
fn an_unusable_review_is_a_problem(#[case] routes: &str, #[case] reason: &str) {
    let list = format!("users={USERS}");

    let problem = reviewed(Some("iam-control"), Some(&list), Some(routes)).unwrap_err();

    assert!(
        problem.starts_with(&format!("SERVICE_ACCOUNT_ROUTES: {reason}")),
        "{problem}"
    );
}

#[test]
fn a_review_without_an_allow_list_is_a_problem_and_a_broken_list_is_named_once() {
    assert_eq!(
        reviewed(None, None, Some(ROUTES)).unwrap_err(),
        "SERVICE_ACCOUNT_ROUTES: is only used with SERVICE_ACCOUNT_ALLOWLIST"
    );
    assert_eq!(
        reviewed(Some("iam-control"), None, Some(ROUTES)).unwrap_err(),
        "SERVICE_ACCOUNT_ALLOWLIST: is required when SERVICE_ACCOUNT_AUDIENCE is set"
    );
}
