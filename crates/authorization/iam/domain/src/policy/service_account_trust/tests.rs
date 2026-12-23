use rstest::rstest;

use super::{InvalidServiceAccount, ServiceAccountBinding, ServiceAccountTrust};

const USERS: &str = "system:serviceaccount:user-service:route-register";

fn binding(principal: &str, account: &str) -> ServiceAccountBinding {
    ServiceAccountBinding::parse(&format!(
        "{principal}=system:serviceaccount:{account}:route-register"
    ))
    .unwrap()
}

#[test]
fn an_entry_names_a_principal_and_the_user_name_of_an_account() {
    let binding = ServiceAccountBinding::parse(&format!("user-service={USERS}")).unwrap();

    assert_eq!(binding.principal().as_str(), "user-service");
    assert_eq!(binding.username(), USERS);
}

#[test]
fn an_entry_without_an_equals_sign_is_refused() {
    let error = ServiceAccountBinding::parse(USERS).unwrap_err();

    assert_eq!(error, InvalidServiceAccount::Shape(USERS.to_owned()));
}

#[rstest]
#[case("")]
#[case("User")]
#[case("user_service")]
fn a_principal_that_is_no_service_name_is_refused(#[case] principal: &str) {
    let error = ServiceAccountBinding::parse(&format!("{principal}={USERS}")).unwrap_err();

    assert_eq!(
        error,
        InvalidServiceAccount::Principal(principal.to_owned())
    );
}

#[rstest]
#[case("iam")]
#[case("federation")]
fn a_reserved_principal_is_refused(#[case] principal: &str) {
    let error = ServiceAccountBinding::parse(&format!("{principal}={USERS}")).unwrap_err();

    assert_eq!(
        error.to_string(),
        format!("the service name {principal} is reserved")
    );
}

#[rstest]
#[case("system:serviceaccount:a:b")]
#[case("system:serviceaccount:a-1:b.c-2")]
fn a_dns_label_and_a_dns_subdomain_make_an_account(#[case] username: &str) {
    assert!(ServiceAccountBinding::parse(&format!("svc={username}")).is_ok());
}

#[rstest]
#[case("")]
#[case("system:node:a")]
#[case("system:serviceaccount:a")]
#[case("system:serviceaccount::b")]
#[case("system:serviceaccount:a:")]
#[case("system:serviceaccount:a:b:c")]
#[case("system:serviceaccount:A:b")]
#[case("system:serviceaccount:-a:b")]
#[case("system:serviceaccount:a-:b")]
#[case("system:serviceaccount:a.b:c")]
#[case("system:serviceaccount:a:b..c")]
#[case("system:serviceaccount:a:*")]
#[case(" system:serviceaccount:a:b")]
fn any_other_user_name_is_refused(#[case] username: &str) {
    let error = ServiceAccountBinding::parse(&format!("svc={username}")).unwrap_err();

    assert_eq!(error, InvalidServiceAccount::Account(username.to_owned()));
}

#[test]
fn the_longest_namespace_and_account_are_accepted_and_one_more_character_is_not() {
    let parse = |namespace: usize, name: usize| {
        ServiceAccountBinding::parse(&format!(
            "svc=system:serviceaccount:{}:{}",
            "a".repeat(namespace),
            "b".repeat(name)
        ))
    };

    assert!(parse(63, 253).is_ok());
    assert!(parse(64, 1).is_err());
    assert!(parse(1, 254).is_err());
}

#[test]
fn only_a_listed_account_has_a_principal() {
    let trust = ServiceAccountTrust::new(
        "iam-control".to_owned(),
        vec![binding("users", "a"), binding("notes", "b")],
    )
    .unwrap();

    assert_eq!(trust.audience(), "iam-control");
    assert_eq!(
        trust
            .principal_of("system:serviceaccount:b:route-register")
            .unwrap()
            .as_str(),
        "notes"
    );
    assert_eq!(
        trust.principal_of("system:serviceaccount:c:route-register"),
        None
    );
}

#[test]
fn one_account_or_one_principal_named_twice_is_refused() {
    let trust = |bindings| ServiceAccountTrust::new("iam-control".to_owned(), bindings);

    assert_eq!(
        trust(vec![binding("users", "a"), binding("notes", "a")]).unwrap_err(),
        InvalidServiceAccount::Repeated("system:serviceaccount:a:route-register".to_owned())
    );
    assert_eq!(
        trust(vec![binding("users", "a"), binding("users", "b")]).unwrap_err(),
        InvalidServiceAccount::Repeated("users".to_owned())
    );
}
