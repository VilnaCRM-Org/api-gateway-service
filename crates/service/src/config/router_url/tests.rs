use std::net::SocketAddr;

use rstest::rstest;

use super::{NOT_A_ROUTER_URL, NOT_LOOPBACK, router_url, router_url_with};

fn address(value: &str) -> SocketAddr {
    value.parse().unwrap()
}

fn loopback_only(_host: &str, port: u16) -> Vec<SocketAddr> {
    vec![
        SocketAddr::new("::1".parse().unwrap(), port),
        SocketAddr::new("127.0.0.1".parse().unwrap(), port),
    ]
}

fn also_public(_host: &str, port: u16) -> Vec<SocketAddr> {
    vec![
        SocketAddr::new("127.0.0.1".parse().unwrap(), port),
        SocketAddr::new("10.0.0.7".parse().unwrap(), port),
    ]
}

fn unresolved(_host: &str, _port: u16) -> Vec<SocketAddr> {
    Vec::new()
}

#[rstest]
#[case(None)]
#[case(Some(""))]
#[case(Some("   "))]
fn an_unset_or_blank_value_names_no_router(#[case] raw: Option<&str>) {
    assert_eq!(router_url(raw), Ok(None));
}

#[rstest]
#[case("http://127.0.0.1:4000", "127.0.0.1:4000")]
#[case(" http://127.0.0.1:4000/ ", "127.0.0.1:4000")]
#[case("http://127.8.9.10:4000", "127.8.9.10:4000")]
#[case("http://[::1]:4000", "[::1]:4000")]
#[case("HTTP://127.0.0.1:4000", "127.0.0.1:4000")]
fn a_loopback_address_is_kept_as_written(#[case] raw: &str, #[case] expected: &str) {
    assert_eq!(router_url(Some(raw)), Ok(Some(address(expected))));
}

#[test]
fn localhost_resolving_to_loopback_only_keeps_its_first_address() {
    assert_eq!(
        router_url_with(Some("http://LocalHost:4000"), loopback_only),
        Ok(Some(address("[::1]:4000")))
    );
}

#[test]
fn localhost_resolves_through_the_system_resolver_to_a_loopback_address() {
    let resolved = router_url(Some("http://localhost:4000")).unwrap().unwrap();

    assert!(resolved.ip().is_loopback());
    assert_eq!(resolved.port(), 4000);
}

#[rstest]
#[case::also_public(also_public)]
#[case::unresolved(unresolved)]
fn localhost_that_resolves_off_loopback_or_not_at_all_is_refused(
    #[case] resolver: fn(&str, u16) -> Vec<SocketAddr>,
) {
    assert_eq!(
        router_url_with(Some("http://localhost:4000"), resolver),
        Err(NOT_LOOPBACK.to_owned())
    );
}

#[rstest]
#[case("http://10.0.0.7:4000")]
#[case("http://0.0.0.0:4000")]
#[case("http://[::]:4000")]
#[case("http://[::ffff:127.0.0.1]:4000")]
#[case("http://federation-router:4000")]
#[case("http://localhost.example.com:4000")]
fn a_host_that_is_not_loopback_is_refused(#[case] raw: &str) {
    assert_eq!(
        router_url_with(Some(raw), loopback_only),
        Err(NOT_LOOPBACK.to_owned())
    );
}

#[rstest]
#[case("127.0.0.1:4000")]
#[case("https://127.0.0.1:4000")]
#[case("unix:/run/router.sock")]
#[case("http://127.0.0.1")]
#[case("http://127.0.0.1:0")]
#[case("http://127.0.0.1:4000/graphql")]
#[case("http://127.0.0.1:4000/?a=b")]
#[case("http://user@127.0.0.1:4000")]
#[case("http://")]
#[case("not a url")]
fn a_value_that_is_no_bare_http_url_is_refused(#[case] raw: &str) {
    assert_eq!(router_url(Some(raw)), Err(NOT_A_ROUTER_URL.to_owned()));
}
