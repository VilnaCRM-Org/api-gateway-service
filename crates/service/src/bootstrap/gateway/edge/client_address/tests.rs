use std::net::{IpAddr, SocketAddr};

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use rstest::rstest;
use test_support::log::LogRecorder;

use super::PeerRule;
use crate::config::{ClientAddressSettings, TrustedPeers};

const PEER: &str = "10.42.0.9";

fn rule(header: Option<&str>, peer: &str) -> PeerRule {
    let settings = ClientAddressSettings {
        header: header.map(|name| HeaderName::from_bytes(name.as_bytes()).unwrap()),
        trusted: TrustedPeers::parse("10.42.0.0/16").unwrap(),
    };
    PeerRule::new(&settings, SocketAddr::new(peer.parse().unwrap(), 4000))
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.append(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    headers
}

/// The address taken from `values` of the header, and how many refusals were counted.
fn taken(peer: &str, values: &[&str]) -> (String, usize) {
    let pairs: Vec<(&str, &str)> = values
        .iter()
        .map(|value| ("X-Edge-Client-Ip", *value))
        .collect();
    let mut headers = headers(&pairs);
    let (log, _guard) = LogRecorder::install();
    let address = rule(Some("x-edge-client-ip"), peer).take(&mut headers);
    assert!(headers.is_empty());
    (
        address.to_string(),
        log.lines()
            .iter()
            .filter(|line| line.field("metric") == Some("proxy_header_refused_total"))
            .count(),
    )
}

#[rstest]
#[case::v4(&["203.0.113.7"], "203.0.113.7", 0)]
#[case::v6(&["2001:db8::7"], "2001:db8::7", 0)]
#[case::absent(&[], PEER, 0)]
#[case::empty(&[""], PEER, 1)]
#[case::port(&["203.0.113.7:443"], PEER, 1)]
#[case::v6_port(&["[2001:db8::7]:443"], PEER, 1)]
#[case::list(&["203.0.113.7, 198.51.100.1"], PEER, 1)]
#[case::repeated(&["203.0.113.7", "203.0.113.7"], PEER, 1)]
#[case::name(&["client.example"], PEER, 1)]
fn a_trusted_peer_names_one_address(
    #[case] values: &[&str],
    #[case] client: &str,
    #[case] refused: usize,
) {
    assert_eq!(taken(PEER, values), (client.to_owned(), refused));
}

#[test]
fn any_other_peer_names_nobody() {
    assert_eq!(
        taken("192.0.2.1", &["203.0.113.7"]),
        ("192.0.2.1".to_owned(), 1)
    );
    assert_eq!(taken("192.0.2.1", &[]), ("192.0.2.1".to_owned(), 0));
}

#[test]
fn every_spelling_of_the_header_is_removed_and_only_the_exact_one_is_read() {
    let mut headers = headers(&[("x_edge-client_ip", "203.0.113.7"), ("x-other", "kept")]);

    let client = rule(Some("x-edge-client-ip"), PEER).take(&mut headers);

    assert_eq!(client, PEER.parse::<IpAddr>().unwrap());
    assert_eq!(headers.len(), 1);
    assert!(headers.contains_key("x-other"));
}

#[test]
fn without_the_setting_no_header_is_read_or_removed() {
    let mut headers = headers(&[("cf-connecting-ip", "203.0.113.7")]);
    let rule = rule(None, PEER);

    assert_eq!(rule.take(&mut headers), PEER.parse::<IpAddr>().unwrap());
    assert_eq!(headers.len(), 1);
    assert!(!rule.reads_header());
    assert!(!rule.is_pooled());
}

#[test]
fn only_a_trusted_peer_that_may_name_clients_is_a_pool() {
    assert!(rule(Some("cf-connecting-ip"), PEER).is_pooled());
    assert!(!rule(Some("cf-connecting-ip"), "192.0.2.1").is_pooled());
    assert!(rule(Some("cf-connecting-ip"), "192.0.2.1").reads_header());
}
