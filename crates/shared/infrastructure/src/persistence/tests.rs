use super::*;

#[test]
fn a_statement_timeout_is_sent_in_whole_milliseconds() {
    assert_eq!(
        statement_timeout_millis(Duration::from_millis(1500)),
        "1500"
    );
    assert_eq!(statement_timeout_millis(MIN_STATEMENT_TIMEOUT), "1");
    assert_eq!(
        statement_timeout_millis(MAX_STATEMENT_TIMEOUT),
        "2073600000"
    );
}

#[test]
fn a_zero_or_sub_millisecond_statement_timeout_never_disables_the_limit() {
    assert_eq!(statement_timeout_millis(Duration::ZERO), "1");
    assert_eq!(statement_timeout_millis(Duration::from_micros(500)), "1");
}

#[test]
fn a_statement_timeout_above_the_maximum_is_lowered_to_it() {
    assert_eq!(
        statement_timeout_millis(Duration::from_hours(30 * 24)),
        "2073600000"
    );
    assert_eq!(statement_timeout_millis(Duration::MAX), "2073600000");
}

#[tokio::test]
async fn an_unparsable_url_is_rejected_without_network_access() {
    let settings = PostgresSettings {
        url: "not a url".to_owned(),
        max_connections: 1,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime: POOL_MAX_LIFETIME,
    };

    let result = connect_lazy(&settings);

    assert!(matches!(result, Err(sqlx::Error::Configuration(_))));
}

#[tokio::test]
async fn a_valid_url_gives_a_pool_that_has_not_connected() {
    let settings = PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned(),
        max_connections: 3,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime: POOL_MAX_LIFETIME,
    };

    let pool = connect_lazy(&settings).unwrap();

    assert_eq!(pool.size(), 0);
    assert_eq!(pool.options().get_max_connections(), 3);
    assert_eq!(
        pool.options().get_acquire_timeout(),
        Duration::from_millis(100)
    );
}

#[tokio::test]
async fn an_idle_connection_is_kept_until_its_lifetime_ends() {
    let settings = PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned(),
        max_connections: 3,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime: POOL_MAX_LIFETIME,
    };

    let pool = connect_lazy(&settings).unwrap();

    assert_eq!(pool.options().get_idle_timeout(), None);
    assert_eq!(
        pool.options().get_max_lifetime(),
        Some(Duration::from_mins(30))
    );
}

#[tokio::test]
async fn a_quiet_pool_keeps_a_warm_connection_without_opening_it_up_front() {
    let settings = PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned(),
        max_connections: 3,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime: POOL_MAX_LIFETIME,
    };

    let pool = connect_lazy(&settings).unwrap();

    assert_eq!(pool.options().get_min_connections(), WARM_CONNECTIONS);
    assert_eq!(WARM_CONNECTIONS, 1);
    assert_eq!(pool.size(), 0);
}

#[tokio::test]
async fn a_shortened_lifetime_is_kept_and_never_drops_below_the_minimum() {
    let settings = |max_lifetime| PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned(),
        max_connections: 3,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime,
    };

    let short = connect_lazy(&settings(Duration::from_secs(1))).unwrap();
    let zero = connect_lazy(&settings(Duration::ZERO)).unwrap();
    let floor = connect_lazy(&settings(MIN_POOL_MAX_LIFETIME)).unwrap();

    assert_eq!(
        short.options().get_max_lifetime(),
        Some(Duration::from_secs(1))
    );
    assert_eq!(
        zero.options().get_max_lifetime(),
        Some(MIN_POOL_MAX_LIFETIME)
    );
    assert_eq!(
        floor.options().get_max_lifetime(),
        Some(MIN_POOL_MAX_LIFETIME)
    );
    assert_eq!(MIN_POOL_MAX_LIFETIME, Duration::from_millis(100));
}
