use rstest::rstest;

use super::super::tests::valid;
use crate::cli::ServiceAccountArgs;
use crate::config::Config;

const USERS: &str = "system:serviceaccount:users:route-register";

/// The configuration, or the first problem as `variable: reason`.
fn configured(audience: Option<&str>, allowlist: Option<&str>) -> Result<Config, String> {
    let mut args = valid();
    args.service_accounts = ServiceAccountArgs {
        audience: audience.map(str::to_owned),
        allowlist: allowlist.map(str::to_owned),
    };
    Config::from_args(args).map_err(|errors| {
        let problems: Vec<String> = errors
            .problems()
            .iter()
            .map(|problem| format!("{}: {}", problem.variable, problem.reason))
            .collect();
        problems.join("; ")
    })
}

#[rstest]
#[case(None, None)]
#[case(Some(""), Some(" "))]
fn no_service_account_is_trusted_by_default(
    #[case] audience: Option<&str>,
    #[case] allowlist: Option<&str>,
) {
    let config = configured(audience, allowlist).unwrap();

    assert_eq!(config.service_accounts, None);
}

#[test]
fn a_list_names_the_accounts_and_their_principals() {
    let list = format!("users={USERS}, notes=system:serviceaccount:notes:route-register");

    let trust = configured(Some(" iam-control "), Some(&list))
        .unwrap()
        .service_accounts
        .unwrap();

    assert_eq!(trust.audience(), "iam-control");
    assert_eq!(trust.principal_of(USERS).unwrap().as_str(), "users");
    assert_eq!(
        trust
            .principal_of("system:serviceaccount:notes:route-register")
            .unwrap()
            .as_str(),
        "notes"
    );
}

#[test]
fn one_variable_needs_the_other() {
    assert_eq!(
        configured(Some("iam-control"), None).unwrap_err(),
        "SERVICE_ACCOUNT_ALLOWLIST: is required when SERVICE_ACCOUNT_AUDIENCE is set"
    );
    assert_eq!(
        configured(None, Some(&format!("users={USERS}"))).unwrap_err(),
        "SERVICE_ACCOUNT_AUDIENCE: is required when SERVICE_ACCOUNT_ALLOWLIST is set"
    );
}

#[test]
fn an_unusable_list_is_a_problem() {
    let twice = format!("users={USERS},notes={USERS}");
    let trailing = format!("users={USERS},");

    assert_eq!(
        configured(Some("iam-control"), Some(&twice)).unwrap_err(),
        format!("SERVICE_ACCOUNT_ALLOWLIST: \"{USERS}\" is named twice")
    );
    assert!(
        configured(Some("iam-control"), Some(&trailing))
            .unwrap_err()
            .starts_with("SERVICE_ACCOUNT_ALLOWLIST: ")
    );
}
