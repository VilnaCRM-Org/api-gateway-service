use rstest::rstest;

use super::{
    InvalidValkeyCa, InvalidValkeyUrl, ValkeyCaCertificates, ValkeyEndpoint, master_credentials,
    redacted,
};

#[rstest]
#[case("redis://valkey:6379")]
#[case("redis://127.0.0.1:6379/0")]
#[case("redis://user:secret@valkey:6379")]
fn a_redis_url_names_one_server(#[case] url: &str) {
    assert_eq!(
        ValkeyEndpoint::parse(url).unwrap(),
        ValkeyEndpoint::Direct(url.to_owned())
    );
}

#[rstest]
#[case("")]
#[case("valkey:6379")]
#[case("http://valkey:6379")]
#[case("unix:///tmp/valkey.sock")]
fn another_scheme_is_refused(#[case] url: &str) {
    assert_eq!(ValkeyEndpoint::parse(url), Err(InvalidValkeyUrl::Scheme));
}

#[rstest]
#[case("rediss://valkey:6379")]
#[case("rediss://user:secret@valkey:6380/1")]
fn a_rediss_url_names_one_server_over_tls(#[case] url: &str) {
    let endpoint = ValkeyEndpoint::parse(url).unwrap();

    assert_eq!(endpoint, ValkeyEndpoint::Direct(url.to_owned()));
    assert!(endpoint.is_tls());
}

#[test]
fn a_rediss_sentinel_url_names_its_nodes_over_tls_with_the_shared_credentials() {
    let endpoint = ValkeyEndpoint::parse("rediss+sentinel://:s3cret@s1:26380,s2/mymaster").unwrap();

    assert_eq!(
        endpoint,
        ValkeyEndpoint::Sentinel {
            nodes: vec![
                "rediss://:s3cret@s1:26380".to_owned(),
                "rediss://:s3cret@s2:26379".to_owned(),
            ],
            service: "mymaster".to_owned(),
        }
    );
    assert!(endpoint.is_tls());
    assert!(!format!("{endpoint:?}").contains("s3cret"));
}

#[rstest]
#[case("redis://valkey:6379")]
#[case("redis+sentinel://s1:26379/mymaster")]
fn a_plain_url_is_not_tls(#[case] url: &str) {
    assert!(!ValkeyEndpoint::parse(url).unwrap().is_tls());
}

#[rstest]
#[case("rediss://valkey:notaport", InvalidValkeyUrl::Server)]
#[case("rediss+sentinel://s1:26379", InvalidValkeyUrl::SentinelService)]
#[case("rediss+sentinel:///mymaster", InvalidValkeyUrl::SentinelNodes)]
#[case("rediss+unix:///tmp/valkey.sock", InvalidValkeyUrl::Scheme)]
#[case("rediss://valkey:6380/#insecure", InvalidValkeyUrl::Insecure)]
#[case("rediss://valkey:6380#INSECURE", InvalidValkeyUrl::Insecure)]
#[case("redis://valkey:6379/0#insecure", InvalidValkeyUrl::Insecure)]
#[case(
    "rediss+sentinel://s1:26379,s2:26379/mymaster#insecure",
    InvalidValkeyUrl::Insecure
)]
#[case(
    "redis+sentinel://s1:26379/mymaster#insecure",
    InvalidValkeyUrl::Insecure
)]
fn a_malformed_or_insecure_url_is_refused_with_its_reason(
    #[case] url: &str,
    #[case] expected: InvalidValkeyUrl,
) {
    assert_eq!(ValkeyEndpoint::parse(url), Err(expected));
}

fn authority() -> ValkeyCaCertificates {
    let directory = std::env::temp_dir().join(format!(
        "valkey-ca-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let files = test_support::tls::self_signed(&directory, "ca", "valkey");
    let pem = std::fs::read(&files.cert).unwrap();
    std::fs::remove_dir_all(&directory).unwrap();
    ValkeyCaCertificates::from_pem(&pem).unwrap()
}

#[tokio::test]
async fn a_tls_server_that_nobody_answers_is_a_connection_error_with_or_without_an_authority() {
    let endpoint = ValkeyEndpoint::parse("rediss://127.0.0.1:1").unwrap();
    let ca = authority();

    for ca in [None, Some(&ca)] {
        let outcome =
            tokio::time::timeout(std::time::Duration::from_secs(10), endpoint.connect(ca))
                .await
                .unwrap();

        assert!(outcome.is_err());
    }
}

#[tokio::test]
async fn a_tls_sentinel_group_that_nobody_answers_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::parse("rediss+sentinel://:s3cret@127.0.0.1:1/mymaster").unwrap();
    let ca = authority();

    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        endpoint.connect(Some(&ca)),
    )
    .await
    .unwrap();

    assert!(outcome.is_err());
}

#[tokio::test]
async fn a_tls_sentinel_group_with_a_user_name_that_nobody_answers_is_a_connection_error() {
    let endpoint =
        ValkeyEndpoint::parse("rediss+sentinel://gateway:s3cret@127.0.0.1:1/mymaster").unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), endpoint.connect(None))
        .await
        .unwrap();

    assert!(outcome.is_err());
}

#[test]
fn a_certificate_file_with_a_certificate_is_accepted() {
    let ca = authority();

    assert!(format!("{ca:?}").contains("pem_bytes"));
    assert!(!format!("{ca:?}").contains("BEGIN"));
}

#[rstest]
#[case::no_certificate("no certificate in here\n", InvalidValkeyCa::Empty)]
#[case::empty("", InvalidValkeyCa::Empty)]
#[case::broken_pem(
    "-----BEGIN CERTIFICATE-----\n@@@@\n-----END CERTIFICATE-----\n",
    InvalidValkeyCa::Unreadable
)]
#[case::not_a_certificate(
    "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    InvalidValkeyCa::Unreadable
)]
fn a_certificate_file_without_a_usable_certificate_is_refused(
    #[case] pem: &str,
    #[case] expected: InvalidValkeyCa,
) {
    assert_eq!(
        ValkeyCaCertificates::from_pem(pem.as_bytes()),
        Err(expected)
    );
}

#[test]
fn a_redis_url_the_client_cannot_read_is_refused() {
    assert_eq!(
        ValkeyEndpoint::parse("redis://valkey:notaport"),
        Err(InvalidValkeyUrl::Server)
    );
}

#[test]
fn a_sentinel_url_names_its_nodes_and_the_monitored_service() {
    let endpoint = ValkeyEndpoint::parse("redis+sentinel://s1:26380,s2/mymaster").unwrap();

    assert_eq!(
        endpoint,
        ValkeyEndpoint::Sentinel {
            nodes: vec!["redis://s1:26380".to_owned(), "redis://s2:26379".to_owned()],
            service: "mymaster".to_owned(),
        }
    );
}

#[rstest]
#[case("redis+sentinel://s1:26379")]
#[case("redis+sentinel://s1:26379/")]
#[case("redis+sentinel://s1:26379/mymaster/0")]
fn a_sentinel_url_needs_exactly_one_service_name(#[case] url: &str) {
    assert_eq!(
        ValkeyEndpoint::parse(url),
        Err(InvalidValkeyUrl::SentinelService)
    );
}

#[rstest]
#[case("redis+sentinel://s 1:26379/mymaster")]
#[case("redis+sentinel://s1:26379,s 2/mymaster")]
fn a_sentinel_node_the_url_parser_refuses_is_refused(#[case] url: &str) {
    assert_eq!(
        ValkeyEndpoint::parse(url),
        Err(InvalidValkeyUrl::SentinelNodes)
    );
}

#[rstest]
#[case("redis://valkey:6379", "redis://valkey:6379")]
#[case("redis://user:s3cret@valkey:6379", "redis://<redacted>@valkey:6379")]
#[case("valkey:6379", "valkey:6379")]
fn the_redacted_text_drops_only_the_authority_credentials(
    #[case] url: &str,
    #[case] expected: &str,
) {
    assert_eq!(redacted(url), expected);
}

#[rstest]
#[case("redis+sentinel:///mymaster")]
#[case("redis+sentinel://s1:26379,/mymaster")]
#[case("redis+sentinel://s1:port/mymaster")]
#[case("redis+sentinel://user@s1:26379/mymaster")]
fn a_sentinel_node_needs_a_host_and_a_valid_port(#[case] url: &str) {
    assert_eq!(
        ValkeyEndpoint::parse(url),
        Err(InvalidValkeyUrl::SentinelNodes)
    );
}

#[tokio::test]
async fn a_sentinel_group_that_nobody_answers_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::parse("redis+sentinel://127.0.0.1:1/mymaster").unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), endpoint.connect(None))
        .await
        .unwrap();

    assert!(outcome.is_err());
}

#[tokio::test]
async fn a_server_url_the_client_cannot_read_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::Direct("not a url".to_owned());

    assert!(endpoint.connect(None).await.is_err());
}

#[tokio::test]
async fn a_sentinel_node_the_client_cannot_read_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::Sentinel {
        nodes: vec!["not a url".to_owned()],
        service: "mymaster".to_owned(),
    };

    assert!(endpoint.connect(None).await.is_err());
}

#[test]
fn a_sentinel_url_carries_its_credentials_to_every_node_and_to_the_master() {
    let endpoint = ValkeyEndpoint::parse("redis+sentinel://:s3cret@s1:26380,s2/mymaster").unwrap();
    let ValkeyEndpoint::Sentinel { nodes, service } = endpoint else {
        panic!("a Sentinel endpoint was expected");
    };

    assert_eq!(
        nodes,
        ["redis://:s3cret@s1:26380", "redis://:s3cret@s2:26379"]
    );
    assert_eq!(service, "mymaster");
    let redis = master_credentials(&nodes).unwrap();
    assert_eq!(redis.password(), Some("s3cret"));
    assert_eq!(redis.db(), 0);
}

#[test]
fn a_sentinel_url_with_a_user_and_a_password_names_both() {
    let endpoint = ValkeyEndpoint::parse("redis+sentinel://gateway:s3cret@s1/mymaster").unwrap();
    let ValkeyEndpoint::Sentinel { nodes, .. } = endpoint else {
        panic!("a Sentinel endpoint was expected");
    };

    let redis = master_credentials(&nodes).unwrap();
    assert_eq!(redis.username(), Some("gateway"));
    assert_eq!(redis.password(), Some("s3cret"));
}

#[test]
fn a_sentinel_url_without_credentials_authenticates_nowhere() {
    let nodes = vec!["redis://s1:26379".to_owned()];

    assert!(master_credentials(&nodes).is_none());
}

#[test]
fn the_debug_text_of_an_endpoint_never_holds_a_password() {
    for url in [
        "redis://user:s3cret@valkey:6379",
        "redis+sentinel://:s3cret@s1:26379,s2/mymaster",
    ] {
        let text = format!("{:?}", ValkeyEndpoint::parse(url).unwrap());

        assert!(!text.contains("s3cret"), "{text}");
    }
}

#[tokio::test]
async fn a_plain_sentinel_group_with_a_password_that_nobody_answers_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::parse("redis+sentinel://:s3cret@127.0.0.1:1/mymaster").unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), endpoint.connect(None))
        .await
        .unwrap();

    assert!(outcome.is_err());
}

#[tokio::test]
async fn a_tls_sentinel_group_without_credentials_that_nobody_answers_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::parse("rediss+sentinel://127.0.0.1:1/mymaster").unwrap();

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), endpoint.connect(None))
        .await
        .unwrap();

    assert!(outcome.is_err());
}

#[tokio::test]
async fn a_tls_sentinel_node_the_client_cannot_read_is_a_connection_error() {
    let endpoint = ValkeyEndpoint::Sentinel {
        nodes: vec!["rediss://not a url".to_owned()],
        service: "mymaster".to_owned(),
    };

    assert!(endpoint.connect(None).await.is_err());
}
