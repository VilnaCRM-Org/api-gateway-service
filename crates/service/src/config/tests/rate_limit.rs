//! The rate limit variables of the gateway: `RATE_LIMIT_STORE_URL`, `RATE_LIMIT_STORE_TIMEOUT`
//! and `RATE_LIMIT_BREAKER_OPEN_DURATION`.

use std::time::Duration;

use iam_infrastructure::ValkeyEndpoint;
use rstest::rstest;

use super::{gateway_problems, some, valid_gateway};
use crate::config::{DEFAULT_RATE_LIMIT_STORE_URL, GatewayConfig};

#[test]
fn the_defaults_are_the_local_valkey_ten_milliseconds_and_a_five_second_breaker() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(
        config.rate_limit.store,
        ValkeyEndpoint::Direct(DEFAULT_RATE_LIMIT_STORE_URL.to_owned())
    );
    assert_eq!(config.rate_limit.store_timeout, Duration::from_millis(10));
    assert_eq!(
        config.rate_limit.breaker_open_duration,
        Duration::from_secs(5)
    );
}

#[rstest]
#[case("redis://valkey:6379")]
#[case("redis+sentinel://sentinel-0:26379,sentinel-1:26379/iam-rate-limit")]
fn a_valkey_url_is_taken_as_given(#[case] url: &str) {
    let mut args = valid_gateway();
    args.rate_limit_store_url = some(url);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.rate_limit.store, ValkeyEndpoint::parse(url).unwrap());
}

#[rstest]
#[case("rediss://valkey:6380")]
#[case("rediss+sentinel://sentinel-0:26379,sentinel-1:26379/iam-rate-limit")]
fn a_tls_valkey_url_is_taken_as_given(#[case] url: &str) {
    let mut args = valid_gateway();
    args.rate_limit_store_url = some(url);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.rate_limit.store, ValkeyEndpoint::parse(url).unwrap());
    assert!(config.rate_limit.store.is_tls());
    assert!(config.rate_limit.store_ca.is_none());
}

#[rstest]
#[case("")]
#[case("memcached://valkey:11211")]
#[case("redis+sentinel://sentinel:26379")]
#[case("rediss://valkey:6380/#insecure")]
#[case("rediss+sentinel://sentinel-0:26379,sentinel-1:26379/iam-rate-limit#insecure")]
fn a_url_that_names_no_valkey_names_its_variable_and_never_echoes_it(#[case] url: &str) {
    let mut args = valid_gateway();
    args.rate_limit_store_url = some(url);

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "RATE_LIMIT_STORE_URL");
    assert!(url.is_empty() || !problems[0].1.contains(url));
}

#[rstest]
#[case("1ms", 1)]
#[case("10ms", 10)]
#[case("50ms", 50)]
fn a_timeout_from_one_to_fifty_milliseconds_is_taken_as_given(
    #[case] raw: &str,
    #[case] millis: u64,
) {
    let mut args = valid_gateway();
    args.rate_limit_store_timeout = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(
        config.rate_limit.store_timeout,
        Duration::from_millis(millis)
    );
}

#[rstest]
#[case("0s")]
#[case("999us")]
#[case("51ms")]
#[case("1s")]
#[case("fast")]
fn a_timeout_outside_one_to_fifty_milliseconds_names_its_variable(#[case] raw: &str) {
    let mut args = valid_gateway();
    args.rate_limit_store_timeout = some(raw);

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "RATE_LIMIT_STORE_TIMEOUT");
}

#[rstest]
#[case("1s", 1)]
#[case("5s", 5)]
#[case("5m", 300)]
fn a_breaker_open_duration_from_one_second_to_five_minutes_is_taken_as_given(
    #[case] raw: &str,
    #[case] seconds: u64,
) {
    let mut args = valid_gateway();
    args.rate_limit_breaker_open_duration = some(raw);

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(
        config.rate_limit.breaker_open_duration,
        Duration::from_secs(seconds)
    );
}

#[rstest]
#[case("0s")]
#[case("999ms")]
#[case("301s")]
#[case("1h")]
#[case("slow")]
fn a_breaker_open_duration_outside_one_second_to_five_minutes_names_its_variable(
    #[case] raw: &str,
) {
    let mut args = valid_gateway();
    args.rate_limit_breaker_open_duration = some(raw);

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "RATE_LIMIT_BREAKER_OPEN_DURATION");
}

#[test]
fn the_flood_guard_defaults_to_two_thousand_requests_per_second_with_a_burst_of_two_thousand() {
    let config = GatewayConfig::from_args(&valid_gateway()).unwrap();

    assert_eq!(config.rate_limit.guard.limit, 2_000);
    assert_eq!(config.rate_limit.guard.period, Duration::from_secs(1));
    assert_eq!(config.rate_limit.guard.burst, 2_000);
}

#[test]
fn the_flood_guard_is_taken_as_given() {
    let mut args = valid_gateway();
    args.rate_limit_guard_limit = some("5000");
    args.rate_limit_guard_period = some("500ms");
    args.rate_limit_guard_burst = some("7000");

    let config = GatewayConfig::from_args(&args).unwrap();

    assert_eq!(config.rate_limit.guard.limit, 5_000);
    assert_eq!(config.rate_limit.guard.period, Duration::from_millis(500));
    assert_eq!(config.rate_limit.guard.burst, 7_000);
}

#[rstest]
#[case("RATE_LIMIT_GUARD_LIMIT", "0")]
#[case("RATE_LIMIT_GUARD_LIMIT", "10000001")]
#[case("RATE_LIMIT_GUARD_LIMIT", "many")]
#[case("RATE_LIMIT_GUARD_PERIOD", "99ms")]
#[case("RATE_LIMIT_GUARD_PERIOD", "2m")]
#[case("RATE_LIMIT_GUARD_PERIOD", "soon")]
#[case("RATE_LIMIT_GUARD_BURST", "0")]
#[case("RATE_LIMIT_GUARD_BURST", "10000001")]
#[case("RATE_LIMIT_GUARD_BURST", "-1")]
fn a_flood_guard_value_out_of_range_names_its_variable(#[case] variable: &str, #[case] raw: &str) {
    let mut args = valid_gateway();
    match variable {
        "RATE_LIMIT_GUARD_LIMIT" => args.rate_limit_guard_limit = some(raw),
        "RATE_LIMIT_GUARD_PERIOD" => args.rate_limit_guard_period = some(raw),
        _ => args.rate_limit_guard_burst = some(raw),
    }

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, variable);
}

/// A directory with a CA certificate for one test, removed when the test ends.
struct Authority(std::path::PathBuf);

impl Authority {
    fn new(name: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "rate-limit-ca-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }

    fn certificate(&self) -> String {
        let files = test_support::tls::self_signed(&self.0, "ca", "valkey");
        files.cert.to_string_lossy().into_owned()
    }

    fn file(&self, content: &str) -> String {
        let path = self.0.join("other.pem");
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Authority {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[test]
fn a_ca_file_with_a_certificate_is_read_for_a_tls_store() {
    let authority = Authority::new("valid");
    let mut args = valid_gateway();
    args.rate_limit_store_url = some("rediss://valkey:6380");
    args.rate_limit_store_ca_file = Some(authority.certificate());

    let config = GatewayConfig::from_args(&args).unwrap();

    assert!(config.rate_limit.store_ca.is_some());
}

#[test]
fn a_ca_file_with_a_plain_store_url_is_refused() {
    let authority = Authority::new("plain");
    let mut args = valid_gateway();
    args.rate_limit_store_url = some("redis://valkey:6379");
    args.rate_limit_store_ca_file = Some(authority.certificate());

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "RATE_LIMIT_STORE_CA_FILE");
}

#[rstest]
#[case::missing_file(None)]
#[case::no_certificate(Some("no certificate in here\n"))]
#[case::unusable_certificate(Some(
    "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"
))]
fn an_unusable_ca_file_names_its_variable_and_never_echoes_its_path(#[case] content: Option<&str>) {
    let authority = Authority::new("unusable");
    let path = content.map_or_else(
        || {
            authority
                .0
                .join("missing.pem")
                .to_string_lossy()
                .into_owned()
        },
        |content| authority.file(content),
    );
    let mut args = valid_gateway();
    args.rate_limit_store_url = some("rediss://valkey:6380");
    args.rate_limit_store_ca_file = Some(path.clone());

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "RATE_LIMIT_STORE_CA_FILE");
    assert!(!problems[0].1.contains(&path));
}

#[test]
fn an_empty_ca_file_variable_is_refused() {
    let mut args = valid_gateway();
    args.rate_limit_store_url = some("rediss://valkey:6380");
    args.rate_limit_store_ca_file = some("");

    let problems = gateway_problems(&args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "RATE_LIMIT_STORE_CA_FILE");
}
