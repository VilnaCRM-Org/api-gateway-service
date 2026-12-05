use super::InvalidSubgraph;
use crate::error::spec::InvalidSpec;
use crate::federation::subgraph::SubgraphName;
use crate::value_object::service_name::ServiceName;

fn stub() -> SubgraphName {
    SubgraphName::new(ServiceName::new("stub").unwrap())
}

#[test]
fn a_missing_federation_link_is_not_federation_v2() {
    let error = InvalidSubgraph::NotFederationV2 { subgraph: stub() };

    assert_eq!(error.code(), Some("NOT_FEDERATION_V2"));
    assert_eq!(
        error.to_string(),
        "The subgraph stub must link the Federation v2 specification with @link."
    );
}

#[test]
fn an_unsupported_directive_names_the_subgraph_the_directive_and_the_coordinate() {
    let error = InvalidSubgraph::UnsupportedDirective {
        subgraph: stub(),
        coordinate: "Project.owner".to_owned(),
        directive: "requires".to_owned(),
    };

    assert_eq!(error.code(), Some("UNSUPPORTED_DIRECTIVE"));
    assert_eq!(
        error.to_string(),
        "The subgraph stub uses the unsupported federation directive @requires on Project.owner."
    );
}

#[test]
fn a_document_fault_has_no_composition_code_and_keeps_its_message() {
    let error = InvalidSubgraph::from(InvalidSpec::TooLarge { limit: 7 });

    assert_eq!(error.code(), None);
    assert_eq!(error.to_string(), "The document must be at most 7 bytes.");
}

#[test]
fn every_routing_url_violation_names_the_routing_url() {
    use super::InvalidRoutingUrl;

    let violations = [
        InvalidRoutingUrl::Length,
        InvalidRoutingUrl::Scheme,
        InvalidRoutingUrl::UserInfo,
        InvalidRoutingUrl::Fragment,
        InvalidRoutingUrl::Format,
    ];

    assert_eq!(InvalidRoutingUrl::PROPERTY_PATH, "routingUrl");
    assert_eq!(
        violations.map(InvalidRoutingUrl::code),
        ["length", "format", "format", "format", "format"]
    );
    assert_eq!(
        InvalidRoutingUrl::Length.to_string(),
        "This value must contain at most 2048 bytes."
    );
}
