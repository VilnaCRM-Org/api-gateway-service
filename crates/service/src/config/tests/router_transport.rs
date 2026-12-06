//! `GATEWAY_ROUTER_POOL_IDLE` and `GATEWAY_ROUTER_PROTOCOL`: the transport of the router hop
//! (Story 9.2 of issue #27).

use iam_domain::UpstreamProtocol;
use rstest::rstest;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn the_router_hop_is_http_1_1_with_thirty_two_idle_connections_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(
        config.federated.router_transport.protocol,
        UpstreamProtocol::Http1
    );
    assert_eq!(config.federated.router_transport.pool_idle, 32);
}

#[rstest]
#[case::blank("  ", 32)]
#[case::the_smallest("1", 1)]
#[case::trimmed(" 8 ", 8)]
#[case::the_largest("1024", 1024)]
fn a_pool_size_from_one_to_1024_is_kept(#[case] raw: &str, #[case] expected: usize) {
    let mut args = valid_gateway();
    args.gateway_router_pool_idle = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.federated.router_transport.pool_idle, expected);
}

#[rstest]
#[case::zero("0")]
#[case::above_the_largest("1025")]
#[case::negative("-1")]
#[case::not_a_number("many")]
fn any_other_pool_size_stops_the_gateway_and_names_the_variable(#[case] raw: &str) {
    let mut args = valid_gateway();
    args.gateway_router_pool_idle = some(raw);

    assert_eq!(
        gateway_problems(&args),
        [(
            "GATEWAY_ROUTER_POOL_IDLE",
            "must be an integer from 1 to 1024".to_owned()
        )]
    );
}

#[rstest]
#[case::blank("  ", UpstreamProtocol::Http1)]
#[case::http1("http1", UpstreamProtocol::Http1)]
#[case::h2c(" h2c ", UpstreamProtocol::H2c)]
fn a_protocol_names_the_router_hop(#[case] raw: &str, #[case] expected: UpstreamProtocol) {
    let mut args = valid_gateway();
    args.gateway_router_protocol = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.federated.router_transport.protocol, expected);
}

#[rstest]
#[case::https("https")]
#[case::upper_case("H2C")]
#[case::http2("http2")]
fn any_other_protocol_stops_the_gateway_and_names_the_variable(#[case] raw: &str) {
    let mut args = valid_gateway();
    args.gateway_router_protocol = some(raw);

    assert_eq!(
        gateway_problems(&args),
        [("GATEWAY_ROUTER_PROTOCOL", "must be http1 or h2c".to_owned())]
    );
}
