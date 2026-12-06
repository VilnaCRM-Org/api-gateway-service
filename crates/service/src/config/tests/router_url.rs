//! `GATEWAY_ROUTER_URL`: the loopback address of the federation router sidecar that federated
//! routes are forwarded to (Story 5.4 of issue #27).

use std::net::SocketAddr;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn no_router_is_named_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.federated.router_address, None);
}

#[test]
fn a_loopback_url_names_the_router() {
    let mut args = valid_gateway();
    args.gateway_router_url = some("http://127.0.0.1:4000");

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(
        config.federated.router_address,
        Some("127.0.0.1:4000".parse::<SocketAddr>().unwrap())
    );
}

#[test]
fn a_host_that_is_not_loopback_stops_the_gateway_and_names_the_variable_not_the_value() {
    let mut args = valid_gateway();
    args.gateway_router_url = some("http://10.0.0.7:4000");

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "GATEWAY_ROUTER_URL");
    assert!(!problems[0].1.contains("10.0.0.7"));
}
