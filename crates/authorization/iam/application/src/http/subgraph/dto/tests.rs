use iam_domain::{ServiceName, SubgraphBinding, SubgraphPath, UpstreamId};
use validator::Validate as _;

use super::{
    ListSubgraphsParams, RegisterSubgraphRequest, RemovedSubgraphResponse, SubgraphPageResponse,
    SubgraphResponse, parse_service, parse_upstream,
};
use crate::error::IamError;
use crate::query::list_subgraphs::SubgraphPage;
use crate::subgraph_fixtures::{ROUTING_URL, SERVICE, stored};

#[test]
fn a_service_parses_and_a_malformed_one_is_a_violation_of_its_property() {
    assert_eq!(parse_service(SERVICE, "service").unwrap().as_str(), SERVICE);
    let Err(IamError::Invalid(violations)) = parse_service("Stub", "after") else {
        panic!("a violation");
    };
    assert_eq!(violations[0].property_path, "after");
    assert_eq!(violations[0].code, "pattern");
}

#[test]
fn the_default_parameters_ask_for_the_first_page_of_thirty() {
    let query = ListSubgraphsParams::default().into_query().unwrap();

    assert_eq!(query.limit, 30);
    assert_eq!(query.after, None);
    assert!(ListSubgraphsParams::default().validate().is_ok());
    assert!(
        ListSubgraphsParams {
            limit: 101,
            after: None
        }
        .validate()
        .is_err()
    );
}

#[test]
fn a_cursor_is_a_service_name() {
    let query = ListSubgraphsParams {
        limit: 5,
        after: Some("billing".to_owned()),
    }
    .into_query()
    .unwrap();
    let refused = ListSubgraphsParams {
        limit: 5,
        after: Some("Billing".to_owned()),
    }
    .into_query();

    assert_eq!(query.limit, 5);
    assert_eq!(query.after, Some(ServiceName::new("billing").unwrap()));
    assert!(matches!(refused, Err(IamError::Invalid(_))));
}

#[test]
fn a_registration_is_shown_with_its_times_and_a_last_page_has_no_cursor() {
    let page = SubgraphPageResponse::from(SubgraphPage {
        registrations: vec![stored()],
        next_after: None,
    });

    assert_eq!(page.items, vec![SubgraphResponse::from(stored())]);
    assert_eq!(page.items[0].routing_url, ROUTING_URL);
    assert_eq!(page.items[0].created_at, "1970-01-01T00:00:00.000000Z");
    assert_eq!(page.items[0].updated_at, "1970-01-01T00:00:00.000000Z");
    assert_eq!(page.next_cursor, None);
    assert_eq!(
        serde_json::to_value(&page).unwrap()["nextCursor"],
        serde_json::Value::Null
    );
    assert_eq!(
        RemovedSubgraphResponse::from(&ServiceName::new(SERVICE).unwrap()).service,
        SERVICE
    );
}

#[test]
fn the_body_holds_the_routing_url_and_an_optional_binding() {
    let body: RegisterSubgraphRequest =
        serde_json::from_str(r#"{"routingUrl":"http://a:1/graphql"}"#).unwrap();
    let bound: RegisterSubgraphRequest = serde_json::from_str(
        r#"{"routingUrl":"http://a:1/graphql","upstreamId":"u","path":"/graphql"}"#,
    )
    .unwrap();
    let nulls: RegisterSubgraphRequest = serde_json::from_str(
        r#"{"routingUrl":"http://a:1/graphql","upstreamId":null,"path":null}"#,
    )
    .unwrap();

    assert_eq!(
        (body.upstream_id.as_deref(), body.path.as_deref()),
        (None, None)
    );
    assert_eq!(bound.upstream_id.as_deref(), Some("u"));
    assert_eq!(bound.path.as_deref(), Some("/graphql"));
    assert_eq!((nulls.upstream_id, nulls.path), (None, None));
    assert_eq!(body.routing_url, "http://a:1/graphql");
    assert!(body.validate().is_ok());
    assert!(
        serde_json::from_str::<RegisterSubgraphRequest>(r#"{"routingUrl":"x","b":1}"#).is_err()
    );
    assert!(format!("{body:?}").contains("routing_url"));
}

const UPSTREAM: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

#[test]
fn an_upstream_parses_and_a_malformed_one_is_a_violation_of_upstream_id() {
    assert_eq!(
        parse_upstream(UPSTREAM).unwrap(),
        UpstreamId::parse(UPSTREAM).unwrap()
    );
    let Err(IamError::Invalid(violations)) = parse_upstream("core") else {
        panic!("a violation");
    };
    assert_eq!(violations[0].property_path, "upstreamId");
    assert_eq!(violations[0].code, "uuid");
}

#[test]
fn an_unbound_registration_shows_a_null_upstream_and_path_and_a_bound_one_shows_both() {
    let unbound = serde_json::to_value(SubgraphResponse::from(stored())).unwrap();
    let mut parts = stored();
    parts.binding = Some(SubgraphBinding {
        upstream_id: UpstreamId::parse(UPSTREAM).unwrap(),
        path: SubgraphPath::default_path(),
    });
    let bound = SubgraphResponse::from(parts);

    assert_eq!(unbound["upstreamId"], serde_json::Value::Null);
    assert_eq!(unbound["path"], serde_json::Value::Null);
    assert!(unbound.as_object().unwrap().contains_key("upstreamId"));
    assert_eq!(bound.upstream_id.as_deref(), Some(UPSTREAM));
    assert_eq!(bound.path.as_deref(), Some("/graphql"));
}
