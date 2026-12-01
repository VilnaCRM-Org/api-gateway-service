use serde_json::json;

use super::RouteDeclarationObject;
use crate::http::route_configuration::dto::RouteDeclarationDto;
use crate::route_fixtures::UPSTREAM;

fn declaration(graphql: Option<bool>, body_limit_bytes: Option<i64>) -> RouteDeclarationDto {
    serde_json::from_value(json!({
        "methods": ["POST"],
        "pathPattern": "/graphql",
        "service": "core",
        "upstreamId": UPSTREAM,
        "graphql": graphql,
        "bodyLimitBytes": body_limit_bytes,
    }))
    .unwrap()
}

#[test]
fn a_graphql_declaration_without_a_body_limit_shows_the_graphql_default() {
    let object = RouteDeclarationObject::from(declaration(Some(true), None));

    assert!(object.traffic.graphql);
    assert_eq!(object.body_limit_bytes, 65_536);
}

#[test]
fn a_declaration_without_a_body_limit_or_a_graphql_flag_shows_the_default_of_other_routes() {
    let object = RouteDeclarationObject::from(declaration(None, None));

    assert!(!object.traffic.graphql);
    assert_eq!(object.body_limit_bytes, 1_048_576);
}

#[test]
fn a_declared_body_limit_is_shown_as_it_is() {
    let object = RouteDeclarationObject::from(declaration(Some(true), Some(4_096)));

    assert_eq!(object.body_limit_bytes, 4_096);
}
