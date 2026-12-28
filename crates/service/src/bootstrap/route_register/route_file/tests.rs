use std::path::Path;

use iam_domain::ServiceName;
use rstest::rstest;
use serde_json::{Value, json};

use super::{Entry, RouteFile};

const ID: &str = "0198c0de-0000-7000-8000-000000000001";

fn users() -> ServiceName {
    ServiceName::new("users").unwrap()
}

fn entry(name: &str) -> Entry {
    Entry {
        id: ID.to_owned(),
        name: name.to_owned(),
        catalog_service: None,
    }
}

/// A file with one route that has `fields` besides its method and its path.
fn with(fields: &Value) -> Result<RouteFile, String> {
    let mut route = json!({"methods": ["GET"], "pathPattern": "/a", "service": "users"});
    route
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let text = json!({"host": "api.example.test", "routes": [route]}).to_string();
    RouteFile::parse(&text, &users())
}

#[test]
fn names_become_identifiers() {
    let file = with(&json!({"upstream": "main", "ratePolicies": ["slow"]})).unwrap();

    let routes = file.resolved(&[entry("main")], &[entry("slow")]).unwrap();

    assert_eq!(file.host().as_str(), "api.example.test");
    assert!(file.names_upstreams() && file.names_rate_policies());
    assert_eq!(routes[0].upstream_id, ID);
    assert_eq!(routes[0].rate_policy_ids, [ID]);
}

#[test]
fn identifiers_stay() {
    let file = with(&json!({"upstreamId": ID, "ratePolicyIds": [ID]})).unwrap();

    let routes = file.resolved(&[], &[]).unwrap();

    assert!(!file.names_upstreams() && !file.names_rate_policies());
    assert_eq!(routes[0].upstream_id, ID);
    assert_eq!(routes[0].rate_policy_ids, [ID]);
}

#[test]
fn an_unknown_rate_policy_is_named() {
    let file = with(&json!({"upstreamId": ID, "ratePolicies": ["slow"]})).unwrap();

    let error = file.resolved(&[], &[entry("fast")]).unwrap_err();

    assert_eq!(error.to_string(), "there is no rate policy \"slow\"");
}

#[rstest]
#[case::another_service(json!({"service": "notes", "upstream": "a"}), "the service is not users")]
#[case::unknown_field(json!({"upstream": "a", "address": "10.0.0.1"}), "unknown field `address`")]
#[case::no_upstream(json!({}), "missing field `upstreamId`")]
#[case::no_uuid(json!({"upstreamId": "UPSTREAM"}), "upstreamId or ratePolicyIds holds no UUID")]
#[case::both_upstreams(
    json!({"upstream": "a", "upstreamId": ID}),
    "upstream and upstreamId exclude each other"
)]
#[case::no_name(json!({"upstream": 3}), "upstream: invalid type")]
#[case::no_names(
    json!({"upstream": "a", "ratePolicies": "slow"}),
    "ratePolicies: invalid type"
)]
fn a_route_that_cannot_be_sent_is_refused_with_its_position(
    #[case] fields: Value,
    #[case] expected: &str,
) {
    let reason = with(&fields).unwrap_err();

    assert!(
        reason.starts_with(&format!("routes[0]: {expected}")),
        "{reason}"
    );
}

#[rstest]
#[case::no_json("routes", "is no route file: ")]
#[case::no_host(r#"{"routes": []}"#, "is no route file: missing field `host`")]
#[case::unknown_field(
    r#"{"host": "a.test", "routes": [], "force": true}"#,
    "is no route file: unknown field `force`"
)]
#[case::bad_host(r#"{"host": "A.test/x", "routes": []}"#, "host: ")]
fn an_envelope_of_another_form_is_refused(#[case] text: &str, #[case] expected: &str) {
    let reason = RouteFile::parse(text, &users()).unwrap_err();

    assert!(reason.starts_with(expected), "{reason}");
}

#[test]
fn a_file_that_cannot_be_read_is_a_problem_of_its_variable() {
    let errors = RouteFile::read(Path::new("/nonexistent/routes.json"), &users()).unwrap_err();

    assert_eq!(errors.problems()[0].variable, "ROUTE_FILE");
    assert!(errors.problems()[0].reason.starts_with("cannot be read: "));
}

#[rstest]
#[case("test", "api.vilnacrmtest.com")]
#[case("prod", "api.vilnacrm.com")]
fn the_reference_file_of_the_user_service_is_a_route_file(
    #[case] environment: &str,
    #[case] host: &str,
) {
    let path = format!(
        "{}/../../deploy/routes/{environment}/user-service.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let service = ServiceName::new("user-service").unwrap();

    let file = RouteFile::read(Path::new(&path), &service).unwrap();

    assert_eq!(file.host().as_str(), host);
    let routes = file.resolved(&[entry("user-service")], &[]).unwrap();
    assert_eq!(routes.len(), 37);
    assert!(routes.iter().all(|route| route.upstream_id == ID));
}
