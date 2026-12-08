//! `GATEWAY_DOCS_HOSTS`: the hosts on which the public listener serves the merged `OpenAPI`
//! document itself (ADR 0033).

use iam_domain::RouteHost;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

fn host(value: &str) -> RouteHost {
    RouteHost::new(value).unwrap()
}

#[test]
fn no_host_serves_the_document_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.docs_hosts, Vec::<RouteHost>::new());
}

#[test]
fn the_hosts_are_read_comma_separated_trimmed_in_order_and_without_repeats() {
    let mut args = valid_gateway();
    args.gateway_docs_hosts = some(" api.example.com, localhost ,,api.example.com ");

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(
        config.docs_hosts,
        [host("api.example.com"), host("localhost")]
    );
}

#[test]
fn an_empty_value_lists_no_host() {
    let mut args = valid_gateway();
    args.gateway_docs_hosts = some("");

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.docs_hosts, Vec::<RouteHost>::new());
}

#[test]
fn a_host_that_is_no_route_host_names_the_variable_and_not_its_value() {
    for raw in ["API.example.com", "api.example.com:8443", "bad_host"] {
        let mut args = valid_gateway();
        args.gateway_docs_hosts = some(&format!("localhost,{raw}"));

        let problems = gateway_problems(&args);

        assert_eq!(
            problems,
            [(
                "GATEWAY_DOCS_HOSTS",
                "must be a comma-separated list of lower-case host names without a port".to_owned()
            )],
            "{raw}"
        );
    }
}
