use std::path::PathBuf;

use rstest::rstest;

use super::RouteRegisterSettings;
use crate::cli::RouteRegisterArgs;

fn args(service: &str, gateway_url: &str) -> RouteRegisterArgs {
    RouteRegisterArgs {
        service: Option::from(service.to_owned()),
        file: Option::from("/routes/routes.json".to_owned()),
        gateway_url: Option::from(gateway_url.to_owned()),
        token_file: Option::from("/token".to_owned()),
    }
}

/// The variable and the reason of every problem of `args`.
fn problems(args: &RouteRegisterArgs) -> Vec<(&'static str, String)> {
    RouteRegisterSettings::from_args(args)
        .unwrap_err()
        .problems()
        .iter()
        .map(|problem| (problem.variable, problem.reason.clone()))
        .collect()
}

#[test]
fn the_four_variables_are_the_settings() {
    let settings =
        RouteRegisterSettings::from_args(&args("user-service", "http://iam-control:8081")).unwrap();

    assert_eq!(settings.service.as_str(), "user-service");
    assert_eq!(settings.file, PathBuf::from("/routes/routes.json"));
    assert_eq!(settings.gateway_url, "http://iam-control:8081/");
    assert_eq!(settings.token_file, PathBuf::from("/token"));
}

#[test]
fn every_missing_or_blank_variable_is_named() {
    let blank = RouteRegisterArgs {
        file: Option::from(" ".to_owned()),
        ..RouteRegisterArgs::default()
    };

    let names = [
        "ROUTE_SERVICE",
        "ROUTE_FILE",
        "ROUTE_GATEWAY_URL",
        "ROUTE_TOKEN_FILE",
    ];
    assert_eq!(
        problems(&blank),
        names.map(|name| (name, "is required".to_owned()))
    );
}

#[rstest]
#[case::tls("https://iam-control:8081")]
#[case::no_scheme("iam-control:8081")]
#[case::path("http://iam-control:8081/api")]
fn only_a_plain_base_url_is_an_address(#[case] url: &str) {
    let found = problems(&args("user-service", url));

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "ROUTE_GATEWAY_URL");
    assert!(found[0].1.starts_with("must be an http:// URL"));
}

#[test]
fn a_service_that_is_no_name_is_refused() {
    assert_eq!(
        problems(&args("User Service", "http://iam-control")),
        [("ROUTE_SERVICE", "must be the name of a service".to_owned())]
    );
}
