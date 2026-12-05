//! `GATEWAY_SUPERGRAPH_FILE`: the file the gateway writes the supergraph of its snapshot to for its
//! router sidecar (Story 3.9 of issue #27).

use std::path::PathBuf;

use super::{some, valid_gateway};
use crate::config::GatewayConfig;

#[test]
fn no_file_is_written_by_default() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.supergraph_file, None);
}

#[test]
fn an_empty_or_blank_value_writes_no_file() {
    for raw in ["", "   "] {
        let mut args = valid_gateway();
        args.gateway_supergraph_file = some(raw);

        let config = GatewayConfig::from_args(&args).unwrap();

        assert_eq!(config.supergraph_file, None, "{raw:?}");
    }
}

#[test]
fn the_path_is_read_trimmed() {
    let mut args = valid_gateway();
    args.gateway_supergraph_file = some(" /var/run/supergraph/supergraph.graphql ");

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(
        config.supergraph_file,
        Some(PathBuf::from("/var/run/supergraph/supergraph.graphql"))
    );
}
