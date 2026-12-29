use rstest::rstest;

use super::{SecretReference, SecretReferences, secret_references, stand_in_for_secrets};
use crate::cli::{GatewayArgs, MigrateArgs, ServeArgs};

fn some<T: From<String>>(value: &str) -> Option<T> {
    Option::from(T::from(value.to_owned()))
}

fn serve(list: &str) -> ServeArgs {
    let mut args = ServeArgs::default();
    args.secrets.kubernetes_secrets = some(list);
    args.secrets.kubernetes_secrets_namespace = some("keys");
    args
}

/// The variable and the reason of every problem of `args`.
fn problems(mut args: ServeArgs) -> Vec<(&'static str, String)> {
    secret_references(&mut args)
        .unwrap_err()
        .problems()
        .iter()
        .map(|problem| (problem.variable, problem.reason.clone()))
        .collect()
}

#[test]
fn nothing_is_read_when_the_list_is_not_set() {
    assert_eq!(secret_references(&mut ServeArgs::default()), Ok(None));
}

#[test]
fn a_list_names_the_secret_and_the_key_of_each_setting() {
    let mut args = serve(
        "DATABASE_PASSWORD=iam-control-database/password,ACCESS_LOG_CURSOR_KEY=log/cursor-key",
    );

    let found = secret_references(&mut args).unwrap();

    let reference = |variable, secret: &str, key: &str| SecretReference {
        variable,
        secret: secret.to_owned(),
        key: key.to_owned(),
    };
    assert_eq!(
        found,
        Some(SecretReferences {
            namespace: "keys".to_owned(),
            references: vec![
                reference("DATABASE_PASSWORD", "iam-control-database", "password"),
                reference("ACCESS_LOG_CURSOR_KEY", "log", "cursor-key"),
            ],
        })
    );
}

#[rstest]
#[case::empty("")]
#[case::no_place("DATABASE_PASSWORD")]
#[case::no_key("DATABASE_PASSWORD=secret")]
#[case::an_empty_key("DATABASE_PASSWORD=secret/")]
#[case::another_path("DATABASE_PASSWORD=../x")]
#[case::a_longer_path("DATABASE_PASSWORD=a/b/c")]
#[case::a_query("DATABASE_PASSWORD=a?b/c")]
fn a_malformed_list_is_a_problem(#[case] list: &str) {
    let problems = problems(serve(list));

    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0, "KUBERNETES_SECRETS");
    assert!(problems[0].1.starts_with("must be a list such as"));
}

#[rstest]
#[case::unknown("APP_PORT=a/b")]
#[case::of_the_gateway("RATE_LIMIT_STORE_URL=a/b")]
#[case::twice("DATABASE_PASSWORD=a/b,DATABASE_PASSWORD=c/d")]
fn a_setting_that_the_command_takes_from_no_secret_is_a_problem(#[case] list: &str) {
    let problems = problems(serve(list));

    assert_eq!(problems.len(), 1);
    assert!(problems[0].1.starts_with("names a setting twice"));
}

#[test]
fn a_setting_that_is_set_as_well_is_a_problem_that_does_not_show_it() {
    let mut args = serve("KAFKA_SASL_PASSWORD=a/b");
    args.kafka.sasl_password = some("hidden");

    assert_eq!(
        problems(args),
        [(
            "KUBERNETES_SECRETS",
            "names KAFKA_SASL_PASSWORD, which is set as well".to_owned()
        )]
    );
}

#[rstest]
#[case::none(None)]
#[case::empty(some(""))]
#[case::a_path(some("a/b"))]
#[case::too_long(some(&"n".repeat(254)))]
fn the_namespace_has_to_be_a_name(#[case] namespace: Option<String>) {
    let mut args = serve("KAFKA_SASL_PASSWORD=a/b");
    args.secrets.kubernetes_secrets_namespace = namespace;

    assert_eq!(
        problems(args),
        [(
            "KUBERNETES_SECRETS_NAMESPACE",
            "must be the name of a namespace".to_owned()
        )]
    );
}

#[test]
fn a_validation_without_the_api_puts_stand_ins_into_the_settings_of_the_list_only() {
    let mut gateway = GatewayArgs::default();
    gateway.service.secrets.kubernetes_secrets = some(
        "KAFKA_SASL_PASSWORD=a/b,KAFKA_BOOTSTRAP_SASL_PASSWORD=a/b,RATE_LIMIT_STORE_URL=a/url",
    );
    gateway.service.secrets.kubernetes_secrets_namespace = some("n".repeat(253).as_str());
    let mut migrate = MigrateArgs::default();
    migrate.secrets.kubernetes_secrets = some("DATABASE_PASSWORD=a/b");
    migrate.secrets.kubernetes_secrets_namespace = some("keys");

    stand_in_for_secrets(&mut gateway).unwrap();
    stand_in_for_secrets(&mut migrate).unwrap();

    let stand_in = some("not-read-by-check-config-0123456789");
    assert_eq!(gateway.service.kafka.sasl_password, stand_in);
    assert_eq!(gateway.kafka_bootstrap_sasl_password, stand_in);
    assert_eq!(
        gateway.rate_limit_store_url,
        some("rediss://not-read-by-check-config:6379")
    );
    assert_eq!(gateway.service.database.database_password, None);
    assert_eq!(migrate.database.database_password, stand_in);
}

#[test]
fn every_secret_setting_of_the_control_plane_can_come_from_the_list() {
    let mut args = serve(
        "DATABASE_PASSWORD=a/b,KAFKA_SASL_PASSWORD=a/b,KAFKA_PROBE_SASL_PASSWORD=a/b,ACCESS_LOG_CURSOR_KEY=a/b,ACCESS_LOG_QUERY_PASSWORD=a/b",
    );

    stand_in_for_secrets(&mut args).unwrap();

    assert!(args.database.database_password.is_some());
    assert!(args.kafka.sasl_password.is_some());
    assert!(args.kafka.probe_sasl_password.is_some());
    assert!(args.access_log_query.cursor_key.unwrap().expose().len() >= 32);
    assert!(args.access_log_query.query_password.is_some());
}

#[test]
fn a_problem_of_the_list_stops_the_validation_without_the_api() {
    assert!(stand_in_for_secrets(&mut serve("x")).is_err());
    assert_eq!(stand_in_for_secrets(&mut ServeArgs::default()), Ok(()));
}
