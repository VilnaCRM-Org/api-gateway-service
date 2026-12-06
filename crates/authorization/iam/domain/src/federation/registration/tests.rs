use std::time::{Duration, SystemTime};

use rstest::rstest;

use super::{RoutingUrl, SubgraphBinding, SubgraphPath, SubgraphRegistration};
use crate::error::{InvalidRoutingUrl, InvalidSubgraphPath};
use crate::value_object::identifier::UpstreamId;
use crate::value_object::service_name::ServiceName;

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn stub() -> ServiceName {
    ServiceName::new("stub").unwrap()
}

#[rstest]
#[case("http://federation-stub:4001/graphql")]
#[case("https://billing.example.com")]
#[case("https://billing.example.com/")]
#[case("http://billing?tenant=a")]
#[case("http://127.0.0.1:65535/graphql")]
#[case("http://[::1]:4001/graphql")]
#[case("http://[::1]")]
#[case("http://billing/users/@me")]
fn a_routing_url_with_an_http_scheme_and_a_host_is_kept(#[case] value: &str) {
    let url = RoutingUrl::new(value).unwrap();

    assert_eq!(url.as_str(), value);
    assert_eq!(url.to_string(), value);
}

#[rstest]
#[case("ftp://billing/graphql", InvalidRoutingUrl::Scheme)]
#[case("billing:4001/graphql", InvalidRoutingUrl::Scheme)]
#[case("HTTP://billing/graphql", InvalidRoutingUrl::Scheme)]
#[case("ws://billing/graphql", InvalidRoutingUrl::Scheme)]
#[case("http://admin:secret@billing/graphql", InvalidRoutingUrl::UserInfo)]
#[case("https://user@billing", InvalidRoutingUrl::UserInfo)]
#[case("http://billing/graphql#top", InvalidRoutingUrl::Fragment)]
#[case("http://billing#", InvalidRoutingUrl::Fragment)]
#[case("http://", InvalidRoutingUrl::Format)]
#[case("http:///graphql", InvalidRoutingUrl::Format)]
#[case("http://:4001/graphql", InvalidRoutingUrl::Format)]
#[case("http://billing:/graphql", InvalidRoutingUrl::Format)]
#[case("http://billing:0/graphql", InvalidRoutingUrl::Format)]
#[case("http://billing:65536/graphql", InvalidRoutingUrl::Format)]
#[case("http://billing:+80/graphql", InvalidRoutingUrl::Format)]
#[case("http://billing:http/graphql", InvalidRoutingUrl::Format)]
#[case("http://[::1]:x/graphql", InvalidRoutingUrl::Format)]
#[case("http://bil ling/graphql", InvalidRoutingUrl::Format)]
#[case("http://billing/graph\nql", InvalidRoutingUrl::Format)]
fn a_routing_url_that_the_router_cannot_call_is_refused(
    #[case] value: &str,
    #[case] expected: InvalidRoutingUrl,
) {
    assert_eq!(RoutingUrl::new(value), Err(expected));
    assert_eq!(InvalidRoutingUrl::PROPERTY_PATH, "routingUrl");
}

#[test]
fn a_routing_url_of_at_most_2048_bytes_is_kept_and_a_longer_one_is_refused() {
    let prefix = "http://billing/";
    let longest = format!(
        "{prefix}{}",
        "a".repeat(RoutingUrl::MAX_BYTES - prefix.len())
    );
    let longer = format!("{longest}a");

    assert_eq!(RoutingUrl::new(&longest).unwrap().as_str().len(), 2_048);
    assert_eq!(RoutingUrl::new(&longer), Err(InvalidRoutingUrl::Length));
}

#[test]
fn a_registration_holds_the_service_the_routing_url_and_the_time_of_registration() {
    let registration =
        SubgraphRegistration::register(stub(), "http://federation-stub:4001/graphql", at(10))
            .unwrap();

    let parts = registration.parts();
    assert_eq!(parts.service, stub());
    assert_eq!(
        parts.routing_url.as_str(),
        "http://federation-stub:4001/graphql"
    );
    assert_eq!(parts.binding, None);
    assert_eq!((parts.created_at, parts.updated_at), (at(10), at(10)));
    assert_eq!(registration.subgraph().graph_value(), "STUB");
}

#[test]
fn a_registration_with_an_invalid_routing_url_is_refused_naming_the_routing_url() {
    let error = SubgraphRegistration::register(stub(), "ftp://stub/graphql", at(10)).unwrap_err();

    assert_eq!(error, InvalidRoutingUrl::Scheme);
    assert_eq!(InvalidRoutingUrl::PROPERTY_PATH, "routingUrl");
}

#[test]
fn a_new_routing_url_replaces_the_old_one_and_keeps_the_time_of_registration() {
    let registration =
        SubgraphRegistration::register(stub(), "http://federation-stub:4001/graphql", at(10))
            .unwrap();

    let moved = registration.with_routing_url(
        RoutingUrl::new("https://stub.example.com/graphql").unwrap(),
        at(20),
    );

    let parts = moved.parts();
    assert_eq!(
        parts.routing_url.as_str(),
        "https://stub.example.com/graphql"
    );
    assert_eq!((parts.created_at, parts.updated_at), (at(10), at(20)));
    assert_eq!(SubgraphRegistration::restore(parts.clone()), moved);
}

const UPSTREAM: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

fn upstream() -> UpstreamId {
    UpstreamId::parse(UPSTREAM).unwrap()
}

#[rstest]
#[case("/graphql")]
#[case("/")]
#[case("/api/v2/graphql")]
#[case("/users/@me/graph-ql_1.0")]
#[case("/v1/%7Bid%7D;a=b,c~d!$&'()*+:")]
#[case("/{id}/\"quoted\"|[x]^\\")]
fn an_absolute_path_is_kept(#[case] value: &str) {
    let path = SubgraphPath::new(value).unwrap();

    assert_eq!(path.as_str(), value);
    assert_eq!(path.to_string(), value);
}

#[rstest]
#[case("", InvalidSubgraphPath::Relative)]
#[case("graphql", InvalidSubgraphPath::Relative)]
#[case("http://stub/graphql", InvalidSubgraphPath::Relative)]
#[case("/graphql?tenant=a", InvalidSubgraphPath::Format)]
#[case("/graphql#top", InvalidSubgraphPath::Format)]
#[case("/graph ql", InvalidSubgraphPath::Format)]
#[case("/graph\tql", InvalidSubgraphPath::Format)]
#[case("/graph\u{7f}ql", InvalidSubgraphPath::Format)]
#[case("/graph<ql", InvalidSubgraphPath::Format)]
#[case("/graph>ql", InvalidSubgraphPath::Format)]
#[case("/graph`ql", InvalidSubgraphPath::Format)]
#[case("/gr\u{e4}ph", InvalidSubgraphPath::Format)]
#[case("/graph\u{a0}ql", InvalidSubgraphPath::Format)]
fn a_path_that_is_not_absolute_or_holds_a_query_is_refused(
    #[case] value: &str,
    #[case] expected: InvalidSubgraphPath,
) {
    assert_eq!(SubgraphPath::new(value), Err(expected));
}

#[test]
fn a_path_of_at_most_2048_bytes_is_kept_and_a_longer_one_is_refused() {
    let longest = format!("/{}", "a".repeat(SubgraphPath::MAX_BYTES - 1));
    let longer = format!("{longest}a");

    assert_eq!(SubgraphPath::new(&longest).unwrap().as_str().len(), 2_048);
    assert_eq!(SubgraphPath::new(&longer), Err(InvalidSubgraphPath::Length));
}

#[test]
fn the_default_path_is_graphql() {
    assert_eq!(SubgraphPath::default_path().as_str(), "/graphql");
    assert_eq!(SubgraphPath::DEFAULT, "/graphql");
}

#[test]
fn a_request_without_an_upstream_or_a_path_binds_nothing() {
    assert_eq!(SubgraphBinding::from_request(None, None), Ok(None));
}

#[test]
fn a_request_with_an_upstream_and_no_path_binds_the_default_path() {
    let binding = SubgraphBinding::from_request(Some(upstream()), None)
        .unwrap()
        .unwrap();

    assert_eq!(binding.upstream_id, upstream());
    assert_eq!(binding.path, SubgraphPath::default_path());
}

#[test]
fn a_request_with_an_upstream_and_a_path_binds_both() {
    let binding = SubgraphBinding::from_request(Some(upstream()), Some("/api/graphql"))
        .unwrap()
        .unwrap();

    assert_eq!(binding.upstream_id, upstream());
    assert_eq!(binding.path.as_str(), "/api/graphql");
}

#[test]
fn a_request_with_a_path_but_no_upstream_is_refused_naming_the_path() {
    assert_eq!(
        SubgraphBinding::from_request(None, Some("/graphql")),
        Err(InvalidSubgraphPath::Unbound)
    );
}

#[test]
fn a_request_with_a_relative_path_is_refused_even_without_an_upstream() {
    assert_eq!(
        SubgraphBinding::from_request(Some(upstream()), Some("graphql")),
        Err(InvalidSubgraphPath::Relative)
    );
    assert_eq!(
        SubgraphBinding::from_request(None, Some("graphql")),
        Err(InvalidSubgraphPath::Relative)
    );
}

#[test]
fn a_new_binding_replaces_the_old_one_and_keeps_the_time_of_registration() {
    let registration =
        SubgraphRegistration::register(stub(), "http://federation-stub:4001/graphql", at(10))
            .unwrap();
    let binding = SubgraphBinding {
        upstream_id: upstream(),
        path: SubgraphPath::default_path(),
    };

    let bound = registration.with_binding(Some(binding.clone()), at(20));

    assert_eq!(bound.parts().binding, Some(binding));
    assert_eq!(
        (bound.parts().created_at, bound.parts().updated_at),
        (at(10), at(20))
    );
    let unbound = bound.with_binding(None, at(30));
    assert_eq!(unbound.parts().binding, None);
    assert_eq!(unbound.parts().updated_at, at(30));
}
