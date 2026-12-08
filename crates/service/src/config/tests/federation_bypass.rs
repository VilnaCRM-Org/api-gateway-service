//! `GATEWAY_FEDERATION_BYPASS`: whether an operation that one subgraph answers alone skips the
//! router (Story 8.6 of issue #27).

use rstest::rstest;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn single_subgraph_operations_bypass_the_router_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert!(config.federated.bypass);
}

#[rstest]
#[case::enabled("true", true)]
#[case::disabled("false", false)]
fn a_boolean_is_kept(#[case] raw: &str, #[case] expected: bool) {
    let mut args = valid_gateway();
    args.gateway_federation_bypass = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.federated.bypass, expected);
}

#[test]
fn a_value_that_is_no_boolean_stops_the_gateway_and_names_the_variable() {
    let mut args = valid_gateway();
    args.gateway_federation_bypass = some("yes");

    assert_eq!(
        gateway_problems(&args),
        [(
            "GATEWAY_FEDERATION_BYPASS",
            "must be true or false".to_owned()
        )]
    );
}
