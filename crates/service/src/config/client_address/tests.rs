use std::net::IpAddr;

use rstest::rstest;

use super::super::tests::valid_gateway;
use super::TrustedPeers;
use crate::config::{ClientAddressSettings, GatewayConfig};

const HEADER: &str = "GATEWAY_CLIENT_ADDRESS_HEADER";
const TRUSTED: &str = "GATEWAY_PROXY_TRUSTED_CIDRS";

fn some(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

/// The settings of (`header`, `trusted`, `proxy protocol`), or the variables with a problem.
fn settings(
    (header, trusted, protocol): (&str, &str, &str),
    app_env: &str,
) -> Result<ClientAddressSettings, Vec<&'static str>> {
    let mut args = valid_gateway();
    args.service.app_env = some(app_env);
    args.gateway_client_address_header = some(header);
    args.gateway_proxy_trusted_cidrs = some(trusted);
    args.gateway_proxy_protocol = some(protocol);
    GatewayConfig::from_args(&args)
        .map(|config| config.client_address)
        .map_err(|errors| {
            errors
                .problems()
                .iter()
                .map(|problem| problem.variable)
                .collect()
        })
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn no_header_is_read_by_default() {
    let settings = settings(("", "", ""), "dev").unwrap();

    assert_eq!(settings, ClientAddressSettings::default());
    assert_eq!(settings.header, None);
    assert!(settings.trusted.is_empty());
}

#[test]
fn the_header_is_read_from_the_trusted_networks() {
    let settings = settings((" CF-Connecting-IP ", "10.42.0.0/16", "false"), "dev").unwrap();

    assert_eq!(settings.header.unwrap().as_str(), "cf-connecting-ip");
    assert!(!settings.trusted.is_empty());
    assert!(settings.trusted.contains(ip("10.42.3.4")));
}

#[rstest]
#[case::header_without_networks(("cf-connecting-ip", "", ""), "dev", &[TRUSTED])]
#[case::header_beside_the_protocol(("cf-connecting-ip", "10.0.0.0/8", "true"), "dev", &[HEADER])]
#[case::no_header_name(("no header", "10.0.0.0/8", ""), "dev", &[HEADER])]
#[case::header_with_a_meaning(("Authorization", "10.0.0.0/8", ""), "dev", &[HEADER])]
#[case::both_malformed(("Host", "10.0.0.0", ""), "dev", &[HEADER, TRUSTED])]
fn settings_that_do_not_fit_are_problems(
    #[case] given: (&str, &str, &str),
    #[case] app_env: &str,
    #[case] expected: &[&str],
) {
    assert_eq!(settings(given, app_env).unwrap_err(), expected);
}

#[test]
fn the_proxy_protocol_needs_networks_in_production_only() {
    let required = |app_env| {
        settings(("", "", "true"), app_env).is_err_and(|problems| problems.contains(&TRUSTED))
    };

    assert!(required("prod"));
    assert!(!required("dev"));
    assert!(
        !settings(("", "10.0.0.0/8", "true"), "prod")
            .is_err_and(|problems| problems.contains(&TRUSTED))
    );
    assert!(
        !settings(("", "", "false"), "prod").is_err_and(|problems| problems.contains(&TRUSTED))
    );
}

#[rstest]
#[case("10.42.0.0/16", "10.42.255.255", true)]
#[case("10.42.0.0/16", "10.43.0.0", false)]
#[case("10.42.0.0/16", "::ffff:10.42.0.1", true)]
#[case("10.42.0.0/16", "::a2a:1", false)]
#[case("10.42.0.7/32", "10.42.0.7", true)]
#[case("10.42.0.7/32", "10.42.0.6", false)]
#[case("128.0.0.0/1", "127.255.255.255", false)]
#[case("fd00::/8", "fdff::1", true)]
#[case("fd00::/8", "fe00::1", false)]
#[case("fd00::1/128", "fd00::1", true)]
#[case("192.0.2.0/24, 10.42.0.0/16", "10.42.0.1", true)]
#[case("", "10.42.0.1", false)]
fn a_network_holds_its_addresses(#[case] list: &str, #[case] peer: &str, #[case] trusted: bool) {
    assert_eq!(
        TrustedPeers::parse(list).unwrap().contains(ip(peer)),
        trusted
    );
}

#[rstest]
#[case("10.42.0.0")]
#[case("10.42.0.1/16")]
#[case("10.42.0.0/33")]
#[case("0.0.0.0/0")]
#[case("::/0")]
#[case("fd00::1/8")]
#[case("10.42.0.0/x")]
#[case("edge/16")]
#[case("10.42.0.0/16,edge")]
fn an_entry_that_is_no_network_is_refused(#[case] list: &str) {
    assert!(TrustedPeers::parse(list).is_err());
}
