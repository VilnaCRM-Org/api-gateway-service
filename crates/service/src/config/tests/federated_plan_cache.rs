//! `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`: how many authorization plans of federated operations
//! the gateway keeps (Story 8.1 of issue #27).

use rstest::rstest;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn the_gateway_keeps_ten_thousand_plans_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.federated.plan_cache_capacity, 10_000);
}

#[rstest]
#[case::the_smallest("1", 1)]
#[case::a_custom_size("250000", 250_000)]
#[case::the_largest("1000000", 1_000_000)]
fn a_capacity_from_one_to_a_million_is_kept(#[case] raw: &str, #[case] expected: u64) {
    let mut args = valid_gateway();
    args.gateway_federated_plan_cache_capacity = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.federated.plan_cache_capacity, expected);
}

#[rstest]
#[case::zero("0")]
#[case::above_a_million("1000001")]
#[case::negative("-5")]
#[case::not_a_number("many")]
fn any_other_capacity_stops_the_gateway_and_names_the_variable(#[case] raw: &str) {
    let mut args = valid_gateway();
    args.gateway_federated_plan_cache_capacity = some(raw);

    let problems = gateway_problems(&args);

    assert_eq!(
        problems,
        [(
            "GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY",
            "must be an integer from 1 to 1000000".to_owned()
        )]
    );
}
