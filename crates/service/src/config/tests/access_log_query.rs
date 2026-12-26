//! The access decision query variables of `serve`: `LOKI_QUERY_URL`, `LOKI_TENANT_ID`,
//! `ACCESS_LOG_QUERY_MAX_RANGE` and `ACCESS_LOG_QUERY_TIMEOUT`.

use std::time::Duration;

use rstest::rstest;

use super::{problems, some, valid, variables};
use crate::config::{
    AppEnv, Config, DEFAULT_LOKI_QUERY_URL, DEFAULT_MAX_RANGE, DEFAULT_TIMEOUT, DecisionSource,
};

#[test]
fn the_values_that_are_set_are_taken_as_given() {
    let mut args = valid();
    args.access_log_query.loki_query_url = some("http://loki:3100");
    args.access_log_query.loki_tenant_id = some("tenant-7");
    args.access_log_query.max_range = some("2h");
    args.access_log_query.hot_retention = some("400days");
    args.access_log_query.timeout = some("750ms");

    let settings = Config::from_args(args).unwrap().access_log_query;

    assert_eq!(settings.query_url.to_string(), "http://loki:3100/");
    assert_eq!(settings.tenant_id, "tenant-7");
    assert_eq!(settings.max_range, Duration::from_hours(2));
    assert_eq!(settings.hot_retention, Some(Duration::from_hours(9_600)));
    assert_eq!(settings.timeout, Duration::from_millis(750));
}

#[test]
fn the_defaults_are_a_day_and_five_seconds_with_the_tenant_iam() {
    let settings = Config::from_args(valid()).unwrap().access_log_query;

    assert_eq!(settings.max_range, DEFAULT_MAX_RANGE);
    assert_eq!(settings.max_range, Duration::from_hours(24));
    assert_eq!(settings.hot_retention, None);
    assert_eq!(settings.timeout, DEFAULT_TIMEOUT);
    assert_eq!(settings.timeout, Duration::from_secs(5));
    assert_eq!(settings.tenant_id, "iam");
}

#[rstest]
#[case::dev("dev")]
#[case::test("test")]
fn the_compose_loki_is_the_default_url_in_dev_and_test(#[case] environment: &str) {
    let mut args = valid();
    args.app_env = some(environment);
    args.access_log_query.loki_query_url = None;

    let settings = Config::from_args(args).unwrap().access_log_query;

    assert_eq!(
        settings.query_url.to_string().trim_end_matches('/'),
        DEFAULT_LOKI_QUERY_URL
    );
}

#[test]
fn a_missing_url_outside_dev_and_test_is_a_problem() {
    let mut args = valid();
    args.access_log_query.loki_query_url = None;

    assert_eq!(
        problems(args),
        [(
            "LOKI_QUERY_URL",
            "is required outside APP_ENV dev and test".to_owned()
        )]
    );
}

#[rstest]
#[case::https("https://loki:3100")]
#[case::no_scheme("loki:3100")]
#[case::unparsable("http://lo ki:3100")]
#[case::with_a_path("http://loki:3100/loki")]
#[case::with_a_query("http://loki:3100/?a=b")]
fn a_url_that_is_not_a_bare_http_url_names_its_variable(#[case] raw: &str) {
    let mut args = valid();
    args.access_log_query.loki_query_url = some(raw);

    assert_eq!(variables(args), ["LOKI_QUERY_URL"]);
}

#[rstest]
#[case::zero("0s")]
#[case::above_a_week("169h")]
#[case::not_a_duration("soon")]
fn a_range_out_of_bounds_names_its_variable(#[case] raw: &str) {
    let mut args = valid();
    args.access_log_query.max_range = some(raw);

    assert_eq!(variables(args), ["ACCESS_LOG_QUERY_MAX_RANGE"]);
}

#[rstest]
#[case::zero("0s")]
#[case::above_400_days("9601h")]
#[case::not_a_duration("soon")]
fn a_retention_out_of_bounds_names_its_variable(#[case] raw: &str) {
    let mut args = valid();
    args.access_log_query.hot_retention = some(raw);

    assert_eq!(variables(args), ["ACCESS_LOG_HOT_RETENTION"]);
}

#[test]
fn a_store_that_keeps_less_than_the_longest_range_is_a_problem() {
    let kept = |raw| {
        let mut args = valid();
        args.access_log_query.max_range = some("72h");
        args.access_log_query.hot_retention = some(raw);
        args
    };

    assert!(Config::from_args(kept("72h")).is_ok());
    assert_eq!(
        problems(kept("71h")),
        [(
            "ACCESS_LOG_HOT_RETENTION",
            "must be at least ACCESS_LOG_QUERY_MAX_RANGE".to_owned()
        )]
    );
}

#[rstest]
#[case::zero("0s")]
#[case::above_two_minutes("121s")]
#[case::not_a_duration("soon")]
fn a_timeout_out_of_bounds_names_its_variable(#[case] raw: &str) {
    let mut args = valid();
    args.access_log_query.timeout = some(raw);

    assert_eq!(variables(args), ["ACCESS_LOG_QUERY_TIMEOUT"]);
}

#[rstest]
#[case("")]
#[case("two words")]
fn a_tenant_that_cannot_be_a_header_value_names_its_variable(#[case] raw: &str) {
    let mut args = valid();
    args.access_log_query.loki_tenant_id = some(raw);

    assert_eq!(variables(args), ["LOKI_TENANT_ID"]);
}

#[test]
fn the_environment_label_of_an_app_environment_is_the_label_of_its_decisions() {
    assert_eq!(crate::config::env_label(AppEnv::Test), "test");
}

const CURSOR_KEY: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn without_a_cursor_key_the_settings_hold_none_and_a_process_key_is_used() {
    let settings = Config::from_args(valid()).unwrap().access_log_query;

    assert_eq!(settings.cursor_key, None);
}

#[test]
fn a_cursor_key_is_taken_as_given_and_never_shown() {
    let mut args = valid();
    args.access_log_query.cursor_key = some(CURSOR_KEY);

    let settings = Config::from_args(args).unwrap().access_log_query;

    assert_eq!(
        settings
            .cursor_key
            .as_ref()
            .map(super::super::access_log_query::CursorKey::as_bytes),
        Some(CURSOR_KEY.as_bytes())
    );
    assert!(!format!("{settings:?}").contains(CURSOR_KEY));
}

#[rstest]
#[case::empty("")]
#[case::too_short("0123456789abcdef0123456789abcde")]
#[case::too_long(&"k".repeat(257))]
fn a_cursor_key_of_the_wrong_length_names_its_variable(#[case] raw: &str) {
    let mut args = valid();
    args.access_log_query.cursor_key = some(raw);

    assert_eq!(variables(args), ["ACCESS_LOG_CURSOR_KEY"]);
}

#[rstest]
#[case::by_default(None, None, DecisionSource::Loki, "iam")]
#[case::loki(Some("loki"), Some("tenant-7"), DecisionSource::Loki, "tenant-7")]
#[case::victoria_logs(Some("victorialogs"), None, gateway_lines(), "0")]
#[case::an_account(Some("victorialogs"), Some("7"), gateway_lines(), "7")]
#[case::a_project(Some("victorialogs"), Some("7:3"), gateway_lines(), "7:3")]
fn the_store_decides_which_tenants_it_takes(
    #[case] store: Option<&str>,
    #[case] tenant: Option<&str>,
    #[case] expected: DecisionSource,
    #[case] expected_tenant: &str,
) {
    let mut args = valid();
    args.iam_namespace = some("api-gateway");
    args.access_log_query.store = store.map(str::to_owned);
    args.access_log_query.loki_tenant_id = tenant.map(str::to_owned);

    let settings = Config::from_args(args).unwrap().access_log_query;

    assert_eq!(settings.source, expected);
    assert_eq!(settings.tenant_id, expected_tenant);
}

#[rstest]
#[case("iam")]
#[case("")]
#[case("7:")]
#[case("7:x")]
#[case("1:2:3")]
#[case("4294967296")]
#[case("+7")]
fn victoria_logs_takes_no_tenant_that_is_not_a_number(#[case] tenant: &str) {
    let mut args = valid();
    args.access_log_query.store = some("victorialogs");
    args.access_log_query.loki_tenant_id = some(tenant);

    assert_eq!(variables(args), ["LOKI_TENANT_ID"]);
}

fn gateway_lines() -> DecisionSource {
    DecisionSource::VictoriaLogs {
        namespace: "api-gateway".to_owned(),
    }
}

#[test]
fn victoria_logs_needs_the_namespace_whose_lines_it_reads() {
    let mut args = valid();
    args.access_log_query.store = some("victorialogs");

    assert_eq!(
        problems(args),
        [(
            "IAM_NAMESPACE",
            "is required when ACCESS_LOG_STORE is victorialogs".to_owned()
        )]
    );
}

#[test]
fn a_login_becomes_a_header_that_no_debug_form_shows() {
    let mut args = valid();
    args.access_log_query.query_username = some("iam-control");
    args.access_log_query.query_password = some("a:b");

    let settings = Config::from_args(args).unwrap().access_log_query;

    let header = settings.authorization.clone().unwrap();
    assert_eq!(header, "Basic aWFtLWNvbnRyb2w6YTpi");
    assert!(!format!("{settings:?}").contains("aWFt"));
}

#[test]
fn no_login_is_sent_when_none_is_set() {
    let settings = Config::from_args(valid()).unwrap().access_log_query;

    assert_eq!(settings.authorization, None);
}

#[rstest]
#[case::no_password(Some("reader"), None, "ACCESS_LOG_QUERY_PASSWORD", "is required with")]
#[case::no_name(
    None,
    Some("secret-word"),
    "ACCESS_LOG_QUERY_USERNAME",
    "is required with"
)]
#[case::an_empty_name(
    Some(""),
    Some("secret-word"),
    "ACCESS_LOG_QUERY_USERNAME",
    "must not be"
)]
#[case::a_colon(
    Some("a:b"),
    Some("secret-word"),
    "ACCESS_LOG_QUERY_USERNAME",
    "must not be"
)]
fn half_a_login_or_an_unusable_name_is_a_problem(
    #[case] name: Option<&str>,
    #[case] password: Option<&str>,
    #[case] variable: &str,
    #[case] reason: &str,
) {
    let mut args = valid();
    args.access_log_query.query_username = name.map(str::to_owned);
    args.access_log_query.query_password = password.map(str::to_owned);

    let problems = problems(args);

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, variable);
    assert!(problems[0].1.starts_with(reason));
    assert!(!problems[0].1.contains("secret-word"));
}

#[test]
fn a_store_that_does_not_exist_is_a_problem() {
    let mut args = valid();
    args.access_log_query.store = some("elasticsearch");

    assert_eq!(
        problems(args),
        [(
            "ACCESS_LOG_STORE",
            "must be loki or victorialogs".to_owned()
        )]
    );
}
