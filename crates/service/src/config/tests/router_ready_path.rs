//! `GATEWAY_ROUTER_READY_PATH`: the readiness endpoint of the router sidecar that the probes of
//! the gateway require (Story 5.7 of issue #27).

use rstest::rstest;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn the_readiness_route_of_hive_router_is_the_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.federated.router_ready_path.as_str(), "/readiness");
}

#[rstest]
#[case::blank("  ", "/readiness")]
#[case::other_route("/ready", "/ready")]
#[case::trimmed(" /health/ready ", "/health/ready")]
#[case::with_a_query("/readiness?verbose=1", "/readiness?verbose=1")]
fn a_path_names_the_readiness_endpoint(#[case] raw: &str, #[case] expected: &str) {
    let mut args = valid_gateway();
    args.gateway_router_ready_path = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.federated.router_ready_path.as_str(), expected);
}

#[rstest]
#[case::relative("readiness")]
#[case::absolute_url("http://127.0.0.1:4000/readiness")]
#[case::fragment("/readiness#top")]
#[case::space("/ready ness")]
#[case::asterisk("*")]
fn a_value_that_is_no_absolute_path_stops_the_gateway_and_names_the_variable_not_the_value(
    #[case] raw: &str,
) {
    let mut args = valid_gateway();
    args.gateway_router_ready_path = some(raw);

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "GATEWAY_ROUTER_READY_PATH");
    assert!(!problems[0].1.contains(raw.trim()), "{}", problems[0].1);
}
