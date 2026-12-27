//! `GATEWAY_TEST_TRAFFIC_FILE`: the accepted test tokens and the synthetic accounts (ADR 0042).

use std::path::PathBuf;

use super::{some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn no_test_token_is_accepted_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.test_traffic_file, None);
}

#[test]
fn the_path_is_read_trimmed() {
    let mut args = valid_gateway();
    args.gateway_test_traffic_file = some(" /etc/service/test-traffic/rules.json ");

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(
        config.test_traffic_file,
        Some(PathBuf::from("/etc/service/test-traffic/rules.json"))
    );
}
