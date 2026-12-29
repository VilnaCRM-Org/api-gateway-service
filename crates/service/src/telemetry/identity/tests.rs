use rstest::rstest;

use super::*;

fn some(value: &str) -> Option<String> {
    Option::from(value.to_owned())
}

#[rstest]
#[case::version(some("1.2.3"), some("abc123"), "1.2.3")]
#[case::revision(None, some("abc123"), "abc123")]
#[case::unknown_version(some("unknown"), some("abc123"), "abc123")]
#[case::empty_version(some(""), some("abc123"), "abc123")]
#[case::nothing(None, None, "unknown")]
#[case::empty(some(""), some(""), "unknown")]
fn the_release_is_the_version_or_the_revision(
    #[case] version: Option<String>,
    #[case] revision: Option<String>,
    #[case] release: &str,
) {
    let origin = Origin {
        version,
        revision,
        ..Origin::default()
    };

    let identity = origin.identity("example");

    assert_eq!(identity.service, "example");
    assert_eq!(identity.release, release);
}

#[rstest]
#[case::deployment(some("prod"), some("test"), "test")]
#[case::mode(some("dev"), None, "dev")]
#[case::empty_deployment(some("dev"), some(""), "dev")]
#[case::invalid_mode(some("Staging of a person"), None, "prod")]
#[case::nothing(None, None, "prod")]
fn the_environment_is_the_deployment_or_the_mode(
    #[case] app_env: Option<String>,
    #[case] deployment: Option<String>,
    #[case] environment: &str,
) {
    let origin = Origin {
        app_env,
        deployment,
        ..Origin::default()
    };

    assert_eq!(origin.identity("example").environment, environment);
}

#[rstest]
#[case(some("dev"), true)]
#[case(some("test"), false)]
#[case(some("prod"), false)]
#[case(None, false)]
fn only_the_development_mode_is_development(#[case] app_env: Option<String>, #[case] is: bool) {
    let origin = Origin {
        app_env,
        ..Origin::default()
    };

    assert_eq!(origin.is_development(), is);
}

#[test]
fn the_variables_are_read_without_a_command_line() {
    let command = <Origin as clap::CommandFactory>::command();

    let read: Vec<_> = command
        .get_arguments()
        .filter_map(clap::Arg::get_env)
        .collect();

    assert_eq!(
        read,
        [
            "SERVICE_VERSION",
            "SERVICE_REVISION",
            "APP_ENV",
            "DEPLOYMENT_ENVIRONMENT"
        ]
    );
}

#[test]
fn a_service_has_the_name_of_its_repository() {
    assert_eq!(
        service_name("https://example.test/owner/some-service"),
        "some-service"
    );
    assert_eq!(service_name("some-service"), "some-service");
}
