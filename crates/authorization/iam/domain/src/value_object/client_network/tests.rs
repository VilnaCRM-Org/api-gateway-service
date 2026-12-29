use std::net::IpAddr;

use rstest::rstest;

use super::{ClientNetwork, InvalidClientNetwork};

fn network(address: &str) -> ClientNetwork {
    ClientNetwork::from(address.parse::<IpAddr>().unwrap())
}

#[rstest]
#[case("203.0.113.77", "203.0.113.0/24", "203.0.113.0")]
#[case("::ffff:203.0.113.77", "203.0.113.0/24", "203.0.113.0")]
#[case("2001:db8:1:2:3:4:5:6", "2001:db8:1::/48", "2001:db8:1::")]
fn an_address_is_cut_to_its_network(
    #[case] address: &str,
    #[case] written: &str,
    #[case] first: &str,
) {
    let network = network(address);

    assert_eq!(network.to_string(), written);
    assert_eq!(network.first_address().to_string(), first);
    assert_eq!(written.parse(), Ok(network));
}

#[rstest]
#[case::full_address("203.0.113.77")]
#[case::host_bits("203.0.113.77/24")]
#[case::another_prefix("203.0.113.0/16")]
#[case::shortened_by_the_collector("203.0.x.x/24")]
#[case::empty("")]
fn a_text_that_is_no_network_is_refused(#[case] text: &str) {
    assert_eq!(text.parse::<ClientNetwork>(), Err(InvalidClientNetwork));
    assert_eq!(
        InvalidClientNetwork.to_string(),
        "this is not a client network"
    );
}
