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
        url: "not a url".to_owned().into(),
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
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned().into(),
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
async fn an_idle_connection_is_kept_for_a_whole_lifetime_and_sqlx_never_retires_one_by_age() {
    let settings = PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned().into(),
        max_connections: 3,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime: POOL_MAX_LIFETIME,
    };

    let pool = connect_lazy(&settings).unwrap();

    assert_eq!(
        pool.options().get_idle_timeout(),
        Some(Duration::from_mins(30))
    );
    assert_eq!(pool.options().get_max_lifetime(), None);
}

#[tokio::test]
async fn a_pool_keeps_a_warm_floor_below_its_maximum_without_opening_it_up_front() {
    let settings = |max_connections| PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned().into(),
        max_connections,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime: POOL_MAX_LIFETIME,
    };

    let single = connect_lazy(&settings(1)).unwrap();
    let service = connect_lazy(&settings(10)).unwrap();

    assert_eq!(single.options().get_min_connections(), 0);
    assert_eq!(service.options().get_min_connections(), WARM_CONNECTIONS);
    assert_eq!(service.options().get_max_connections(), 10);
    assert_eq!(service.size(), 0);
}

#[test]
fn the_warm_floor_always_leaves_a_connection_of_the_maximum_free() {
    assert_eq!(WARM_CONNECTIONS, 6);
    assert_eq!(warm_floor(1), 0);
    assert_eq!(warm_floor(2), 1);
    assert_eq!(warm_floor(WARM_CONNECTIONS), WARM_CONNECTIONS - 1);
    assert_eq!(warm_floor(WARM_CONNECTIONS + 1), WARM_CONNECTIONS);
    assert_eq!(warm_floor(10), WARM_CONNECTIONS);
    assert_eq!(warm_floor(100), WARM_CONNECTIONS);
}

#[tokio::test]
async fn a_shortened_lifetime_is_kept_and_never_drops_below_the_minimum() {
    let settings = |max_lifetime| PostgresSettings {
        url: "postgres://app:unused@127.0.0.1:1/app".to_owned().into(),
        max_connections: 3,
        acquire_timeout: Duration::from_millis(100),
        statement_timeout: Duration::from_secs(1),
        max_lifetime,
    };

    let short = connect_lazy(&settings(Duration::from_secs(1))).unwrap();
    let zero = connect_lazy(&settings(Duration::ZERO)).unwrap();
    let floor = connect_lazy(&settings(MIN_POOL_MAX_LIFETIME)).unwrap();

    assert_eq!(
        short.options().get_idle_timeout(),
        Some(Duration::from_secs(1))
    );
    assert_eq!(
        zero.options().get_idle_timeout(),
        Some(MIN_POOL_MAX_LIFETIME)
    );
    assert_eq!(
        floor.options().get_idle_timeout(),
        Some(MIN_POOL_MAX_LIFETIME)
    );
    assert_eq!(MIN_POOL_MAX_LIFETIME, Duration::from_millis(100));
}

#[test]
fn a_lifetime_below_the_minimum_is_raised_to_it() {
    assert_eq!(pool_lifetime(Duration::ZERO), MIN_POOL_MAX_LIFETIME);
    assert_eq!(pool_lifetime(MIN_POOL_MAX_LIFETIME), MIN_POOL_MAX_LIFETIME);
    assert_eq!(pool_lifetime(POOL_MAX_LIFETIME), POOL_MAX_LIFETIME);
}

#[test]
fn a_retirement_waits_for_its_replacement_at_most_the_acquire_timeout_and_half_a_lifetime() {
    assert_eq!(
        replacement_pause(Duration::from_secs(2), POOL_MAX_LIFETIME),
        Duration::from_secs(2)
    );
    assert_eq!(
        replacement_pause(Duration::from_secs(30), Duration::from_secs(1)),
        Duration::from_millis(500)
    );
    assert_eq!(
        replacement_pause(Duration::from_millis(500), Duration::from_secs(1)),
        Duration::from_millis(500)
    );
}
