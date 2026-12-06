//! `GATEWAY_COMPRESSION_MIN_BYTES`: the smallest response of a federated route that the gateway
//! compresses (Story 8.8 of issue #27).

use rstest::rstest;

use super::{gateway_problems, some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn the_gateway_compresses_federated_responses_from_one_kibibyte_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.federated.compression_min_bytes, 1_024);
}

#[rstest]
#[case::the_smallest("1", 1)]
#[case::a_custom_threshold("4096", 4_096)]
#[case::the_largest("16777216", 16_777_216)]
fn a_threshold_from_one_byte_to_sixteen_mebibytes_is_kept(
    #[case] raw: &str,
    #[case] expected: u64,
) {
    let mut args = valid_gateway();
    args.gateway_compression_min_bytes = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.federated.compression_min_bytes, expected);
}

#[rstest]
#[case::zero("0")]
#[case::above_sixteen_mebibytes("16777217")]
#[case::negative("-1")]
#[case::not_a_number("big")]
fn any_other_threshold_stops_the_gateway_and_names_the_variable(#[case] raw: &str) {
    let mut args = valid_gateway();
    args.gateway_compression_min_bytes = some(raw);

    let problems = gateway_problems(&args);

    assert_eq!(
        problems,
        [(
            "GATEWAY_COMPRESSION_MIN_BYTES",
            "must be an integer from 1 to 16777216".to_owned()
        )]
    );
}
