use std::collections::BTreeMap;

use rstest::rstest;
use shared_domain::Uuid;

use super::{InvalidRouteReview, ReviewedRoutesDraft, ReviewedUpstream, RouteReview};
use crate::policy::service_account_trust::{ServiceAccountBinding, ServiceAccountTrust};
use crate::route::cors::CorsDraft;
use crate::route::fields::RouteFields;
use crate::route::fixtures::{USER, at, draft, fields, upstream_id};
use crate::route::settings::{EnforcementMode, RouteFlag, RouteFlags};
use crate::upstream::UpstreamParts;
use crate::value_object::actor_ref::{ActorRef, SystemComponent};
use crate::value_object::entity_version::EntityVersion;
use crate::value_object::http_method::HttpMethod;
use crate::value_object::identifier::RatePolicyId;
use crate::value_object::service_name::ServiceName;
use crate::value_object::upstream_name::UpstreamName;

const HOST: &str = "api.example.com";
const APP: &str = "https://app.example.com";
const SITE: &str = "https://example.com";

fn trust() -> ServiceAccountTrust {
    let bindings = ["users", "notes", "drill"]
        .map(|name| format!("{name}=system:serviceaccount:{name}-test:web"))
        .iter()
        .map(|entry| ServiceAccountBinding::parse(entry).unwrap())
        .collect();
    ServiceAccountTrust::new("iam-control".to_owned(), bindings).unwrap()
}

fn entry(prefixes: &[&str], anonymous: &[&str]) -> ReviewedRoutesDraft {
    ReviewedRoutesDraft {
        hosts: vec![HOST.to_owned()],
        path_prefixes: prefixes.iter().map(|&text| text.to_owned()).collect(),
        anonymous: anonymous.iter().map(|&text| text.to_owned()).collect(),
        origins: vec![APP.to_owned()],
        operation_origins: BTreeMap::new(),
        upstream: ReviewedUpstream {
            service: "users-web".to_owned(),
            port: 8080,
            forward_credentials: true,
        },
    }
}

fn reviewed(
    entries: impl IntoIterator<Item = (&'static str, ReviewedRoutesDraft)>,
) -> Result<RouteReview, InvalidRouteReview> {
    let drafts: BTreeMap<String, ReviewedRoutesDraft> = entries
        .into_iter()
        .map(|(name, draft)| (name.to_owned(), draft))
        .collect();
    RouteReview::new(&trust(), drafts)
}

fn review() -> RouteReview {
    let entry = entry(
        &["/api/users", "/api/signin"],
        &[
            "POST /api/users",
            "POST /api/signin",
            "GET /api/users/{key}/card",
        ],
    );
    reviewed([("users", entry)]).unwrap()
}

fn service(name: &str) -> ActorRef {
    ActorRef::Service(ServiceName::new(name).unwrap())
}

fn get(host: &str, path: &str) -> RouteFields {
    fields(host, path, &[HttpMethod::Get])
}

fn anonymous(path: &str, methods: &[HttpMethod]) -> RouteFields {
    let mut route = draft(HOST, path, methods);
    route.flags = RouteFlags::default().with(RouteFlag::Anonymous, true);
    RouteFields::new(&route).unwrap()
}

fn audited(path: &str) -> RouteFields {
    let mut route = draft(HOST, path, &[HttpMethod::Get]);
    route.enforcement = EnforcementMode::Audit;
    RouteFields::new(&route).unwrap()
}

#[rstest]
#[case(HOST, "/api/users", true)]
#[case(HOST, "/api/users/{id}/avatar", true)]
#[case(HOST, "/api/users/{rest:*}", true)]
#[case(HOST, "/api/signin/2fa", true)]
#[case(HOST, "/api/users-export", false)]
#[case(HOST, "/api/users/../orders", false)]
#[case(HOST, "/api/users/%2e%2e/orders", false)]
#[case(HOST, "/api/{any}", false)]
#[case(HOST, "/api/{rest:*}", false)]
#[case(HOST, "/api", false)]
#[case(HOST, "/", false)]
#[case("www.example.com", "/api/users", false)]
fn a_principal_writes_routes_at_or_below_its_prefixes_on_its_hosts_only(
    #[case] host: &str,
    #[case] path: &str,
    #[case] admitted: bool,
) {
    assert_eq!(
        review().admits(&service("users"), None, &get(host, path)),
        admitted
    );
}

#[test]
fn a_principal_without_an_entry_writes_no_route() {
    let route = get(HOST, "/api/notes");

    assert!(!review().admits(&service("notes"), None, &route));
    assert!(!review().opens(&service("notes"), None, &route));
}

#[test]
fn an_actor_outside_the_allow_list_is_not_under_review() {
    let route = anonymous("/anything", &[HttpMethod::Get]);
    let actors = [
        ActorRef::User(Uuid::parse(USER).unwrap()),
        ActorRef::System(SystemComponent::Bootstrap),
        service("orders"),
    ];
    for actor in actors {
        assert!(review().admits(&actor, None, &route), "{actor}");
        assert!(!review().opens(&actor, None, &route), "{actor}");
    }
    assert!(RouteReview::default().admits(&service("users"), None, &route));
}

#[rstest]
#[case(anonymous("/api/users", &[HttpMethod::Post]), true)]
#[case(anonymous("/api/users/{id}/card", &[HttpMethod::Get]), true)]
#[case(anonymous("/api/users", &[HttpMethod::Get, HttpMethod::Post]), false)]
#[case(anonymous("/api/users/{id}", &[HttpMethod::Get]), false)]
#[case(anonymous("/api/users/{rest:*}", &[HttpMethod::Post]), false)]
#[case(get(HOST, "/api/users/{id}"), true)]
#[case(audited("/api/users/{id}"), false)]
fn only_the_reviewed_operations_become_anonymous(#[case] route: RouteFields, #[case] opened: bool) {
    assert_eq!(review().opens(&service("users"), None, &route), opened);
}

#[test]
fn a_route_that_was_anonymous_may_close_and_one_that_was_audited_needs_the_key() {
    let closed = get(HOST, "/api/users/{id}");
    let open = anonymous("/api/users/{id}", &[HttpMethod::Get]);
    let review = review();
    let users = service("users");

    assert!(review.opens(&users, Some(&open), &closed));
    assert!(!review.opens(&users, Some(&audited("/api/users/{id}")), &closed));
}

/// `GET /api/users` with the CORS `origins` and `limits` rate policies.
fn guarded(origins: &[&str], limits: &[&str]) -> RouteFields {
    let mut route = draft(HOST, "/api/users", &[HttpMethod::Get]);
    route.cors = (!origins.is_empty()).then(|| CorsDraft {
        origins: origins.iter().map(|&origin| origin.to_owned()).collect(),
        methods: vec![HttpMethod::Get],
        headers: Vec::new(),
        allow_credentials: true,
        max_age_seconds: 60,
    });
    route.rate_policies = limits
        .iter()
        .map(|text| RatePolicyId::parse(text).unwrap())
        .collect();
    RouteFields::new(&route).unwrap()
}

const LIMIT: &str = "0190f2a8-7b3c-7d4e-8f10-0000000000a1";
const OTHER_LIMIT: &str = "0190f2a8-7b3c-7d4e-8f10-0000000000a2";

#[rstest]
#[case(&[], true)]
#[case(&[APP], true)]
#[case(&["https://evil.example"], false)]
#[case(&[APP, "https://evil.example"], false)]
fn a_route_allows_reviewed_origins_only(#[case] origins: &[&str], #[case] admitted: bool) {
    let route = guarded(origins, &[]);

    assert_eq!(review().admits(&service("users"), None, &route), admitted);
}

/// `methods` on `path` with a CORS policy for `origins`.
fn shared(path: &str, methods: &[HttpMethod], origins: &[&str], credentials: bool) -> RouteFields {
    let mut route = draft(HOST, path, methods);
    route.cors = Some(CorsDraft {
        origins: origins.iter().map(|&origin| origin.to_owned()).collect(),
        methods: methods.to_vec(),
        headers: Vec::new(),
        allow_credentials: credentials,
        max_age_seconds: 60,
    });
    RouteFields::new(&route).unwrap()
}

#[rstest]
#[case::its_operation(shared("/api/users/{id}", &[HttpMethod::Post], &[APP, SITE], false), true)]
#[case::with_credentials(shared("/api/users/{id}", &[HttpMethod::Post], &[APP, SITE], true), false)]
#[case::another_method(shared("/api/users/{id}", &[HttpMethod::Get], &[SITE], false), false)]
#[case::one_method_more(
    shared("/api/users/{id}", &[HttpMethod::Get, HttpMethod::Post], &[SITE], false),
    false
)]
#[case::another_path(shared("/api/users", &[HttpMethod::Post], &[SITE], false), false)]
#[case::a_wider_path(shared("/api/users/{rest:*}", &[HttpMethod::Post], &[SITE], false), false)]
#[case::another_origin(
    shared("/api/users/{id}", &[HttpMethod::Post], &["https://evil.example"], false),
    false
)]
fn an_origin_of_one_operation_is_allowed_there_only_and_without_credentials(
    #[case] route: RouteFields,
    #[case] admitted: bool,
) {
    let mut entry = entry(&["/api/users"], &[]);
    entry.operation_origins =
        BTreeMap::from([("POST /api/users/{key}".to_owned(), vec![SITE.to_owned()])]);
    let review = reviewed([("users", entry)]).unwrap();

    assert_eq!(review.admits(&service("users"), None, &route), admitted);
}

#[rstest]
#[case(
    "POST /api/orders",
    SITE,
    "\"POST /api/orders\" has origins and is not of the form <METHOD> <path> below a path prefix of the same entry"
)]
#[case(
    "/api/users",
    SITE,
    "\"/api/users\" has origins and is not of the form <METHOD> <path> below a path prefix of the same entry"
)]
#[case(
    "POST /api/users",
    "http://example.com",
    "\"http://example.com\" is not an exact https origin"
)]
fn an_unusable_origin_of_an_operation_is_refused(
    #[case] operation: &str,
    #[case] origin: &str,
    #[case] message: &str,
) {
    let mut entry = entry(&["/api/users"], &[]);
    entry.operation_origins = BTreeMap::from([(operation.to_owned(), vec![origin.to_owned()])]);

    assert_eq!(
        reviewed([("users", entry)]).unwrap_err().to_string(),
        message
    );
}

#[rstest]
#[case(&[], &[], true)]
#[case(&[], &[LIMIT], true)]
#[case(&[LIMIT], &[LIMIT, OTHER_LIMIT], true)]
#[case(&[LIMIT], &[], false)]
#[case(&[LIMIT, OTHER_LIMIT], &[OTHER_LIMIT], false)]
fn a_principal_drops_no_rate_policy(
    #[case] before: &[&str],
    #[case] after: &[&str],
    #[case] admitted: bool,
) {
    let (before, after) = (guarded(&[], before), guarded(&[], after));

    assert_eq!(
        review().admits(&service("users"), Some(&before), &after),
        admitted
    );
}

#[test]
fn a_principal_takes_over_no_route_from_outside_its_entry() {
    let users = service("users");
    let route = get(HOST, "/api/users");

    assert!(!review().admits(&users, Some(&get(HOST, "/api/orders")), &route));
}

#[test]
fn a_principal_deletes_the_routes_of_its_entry_that_have_no_rate_policy() {
    let review = review();
    let users = service("users");
    let outside = get(HOST, "/api/orders");

    assert!(review.releases(&users, &guarded(&["https://old.example"], &[])));
    assert!(!review.releases(&users, &guarded(&[], &[LIMIT])));
    assert!(!review.releases(&users, &outside));
    assert!(!review.releases(&service("notes"), &outside));
    assert!(review.releases(&service("orders"), &outside));
}

#[rstest]
#[case("users", true, true)]
#[case("users", false, false)]
#[case("users-debug", true, false)]
fn a_principal_forwards_to_its_declared_upstream_only(
    #[case] name: &str,
    #[case] system: bool,
    #[case] allowed: bool,
) {
    let settings = review().upstreams().next().unwrap().settings().clone();
    let upstream = UpstreamParts {
        id: upstream_id(),
        name: UpstreamName::new(name).unwrap(),
        settings,
        system,
        version: EntityVersion::INITIAL,
        created_at: at(1),
        updated_at: at(1),
        deleted_at: None,
    };

    assert_eq!(review().forwards(&service("users"), &upstream), allowed);
    assert!(!review().forwards(&service("notes"), &upstream));
    assert!(review().forwards(&service("orders"), &upstream));
}

#[test]
fn the_upstream_has_the_name_of_the_principal_and_the_namespace_of_its_account() {
    let review = review();
    let upstreams: Vec<_> = review.upstreams().collect();

    let [upstream] = upstreams.as_slice() else {
        panic!("one upstream expected: {upstreams:?}");
    };
    assert_eq!(upstream.name().as_str(), "users");
    let settings = upstream.settings();
    assert_eq!(settings.catalog_service().as_str(), "users");
    assert_eq!(settings.namespace(), "users-test");
    assert_eq!(settings.service_name(), "users-web");
    assert_eq!(settings.port(), 8080);
    assert!(settings.forward_credentials());
}

#[rstest]
#[case(ReviewedRoutesDraft { hosts: Vec::new(), ..entry(&["/api/users"], &[]) }, "users needs at least one host and one path prefix")]
#[case(entry(&[], &[]), "users needs at least one host and one path prefix")]
#[case(ReviewedRoutesDraft { hosts: vec!["API".to_owned()], ..entry(&["/api/users"], &[]) }, "\"API\" is not a lower-case host name")]
#[case(ReviewedRoutesDraft { origins: vec!["*".to_owned()], ..entry(&["/api/users"], &[]) }, "\"*\" is not an exact https origin")]
#[case(entry(&["/"], &[]), "\"/\" is not a path of literal segments below the root")]
#[case(entry(&["/api/{rest:*}"], &[]), "\"/api/{rest:*}\" is not a path of literal segments below the root")]
#[case(entry(&["/api/../admin"], &[]), "\"/api/../admin\" is not a path of literal segments below the root")]
#[case(entry(&["/api/%75sers"], &[]), "\"/api/%75sers\" is not a path of literal segments below the root")]
#[case(entry(&["/api/users/"], &[]), "\"/api/users/\" is not a path of literal segments below the root")]
#[case(entry(&["/api/users"], &["/api/users"]), "\"/api/users\" is not of the form <METHOD> <path> below a path prefix of the same entry")]
#[case(entry(&["/api/users"], &["post /api/users"]), "\"post /api/users\" is not of the form <METHOD> <path> below a path prefix of the same entry")]
#[case(entry(&["/api/users"], &["GET api/users"]), "\"GET api/users\" is not of the form <METHOD> <path> below a path prefix of the same entry")]
#[case(entry(&["/api/users"], &["GET /api/orders"]), "\"GET /api/orders\" is not of the form <METHOD> <path> below a path prefix of the same entry")]
fn an_unusable_entry_is_refused(#[case] entry: ReviewedRoutesDraft, #[case] message: &str) {
    assert_eq!(
        reviewed([("users", entry)]).unwrap_err().to_string(),
        message
    );
}

#[test]
fn an_upstream_that_the_api_would_refuse_is_refused() {
    let mut entry = entry(&["/api/users"], &[]);
    entry.upstream.port = 0;

    let refusal = reviewed([("users", entry)]).unwrap_err();

    assert!(matches!(refusal, InvalidRouteReview::Upstream(name, _) if name.as_str() == "users"));
}

#[test]
fn an_entry_needs_an_account_of_the_allow_list() {
    let refusal = reviewed([("orders", entry(&["/api/orders"], &[]))]).unwrap_err();

    assert_eq!(
        refusal.to_string(),
        "\"orders\" is no principal of the allow-list"
    );
}

#[rstest]
#[case("/api", "notes and users both reach api.example.com/api/users")]
#[case("/api/users", "notes and users both reach api.example.com/api/users")]
#[case(
    "/api/users/notes",
    "notes and users both reach api.example.com/api/users"
)]
fn two_principals_share_no_path_of_a_host(#[case] prefix: &'static str, #[case] message: &str) {
    let users = entry(&["/api/users"], &[]);
    let refusal =
        reviewed([("notes", entry(&[prefix], &[])), ("users", users.clone())]).unwrap_err();

    assert_eq!(refusal.to_string(), message);
    let elsewhere = ReviewedRoutesDraft {
        hosts: vec!["notes.example.com".to_owned()],
        ..entry(&[prefix], &[])
    };
    assert!(reviewed([("notes", elsewhere), ("users", users)]).is_ok());
}
