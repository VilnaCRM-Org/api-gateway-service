use rstest::rstest;

use super::{AutomationRole, UnscopedPrincipal};
use crate::value_object::permission_grant::PermissionGrant;
use crate::value_object::service_name::ServiceName;

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

#[test]
fn the_set_of_roles_is_closed() {
    assert_eq!(
        AutomationRole::parse("route-registrar"),
        Some(AutomationRole::RouteRegistrar)
    );
    assert_eq!(
        AutomationRole::parse("policy-drill"),
        Some(AutomationRole::PolicyDrill)
    );
    assert_eq!(AutomationRole::parse("iam-platform-admin"), None);
    assert_eq!(AutomationRole::parse(""), None);
}

#[test]
fn a_route_registrar_holds_exactly_the_keys_of_its_own_service() {
    let role = AutomationRole::RouteRegistrar;

    assert_eq!(role.role_name(&service("users")), "route-registrar-users");
    assert_eq!(
        role.grants(&service("users")).unwrap(),
        [
            "rest:iam:GET /api/route-configurations/{}",
            "rest:iam:PUT /api/route-configurations/{}",
            "rest:iam:GET /api/upstreams",
            "rest:iam:GET /api/upstreams/{}",
            "rest:iam:POST /api/upstreams",
            "rest:iam:PATCH /api/upstreams/{}",
            "rest:iam:GET /api/rate-policies",
            "iam:route:users",
        ]
    );
}

#[test]
fn a_policy_drill_holds_exactly_the_resync_and_two_reads() {
    let role = AutomationRole::PolicyDrill;

    assert_eq!(role.role_name(&service("drill")), "policy-drill");
    assert_eq!(
        role.grants(&service("drill")).unwrap(),
        [
            "iam:policy:resync",
            "rest:iam:GET /api/bulk-operations/{}",
            "rest:iam:GET /api/policy-status",
        ]
    );
}

#[rstest]
#[case("anonymous")]
#[case("iam")]
#[case("federation")]
fn a_name_whose_route_key_is_not_the_key_of_one_service_is_no_registrar(#[case] name: &str) {
    assert_eq!(
        AutomationRole::RouteRegistrar
            .grants(&service(name))
            .unwrap_err(),
        UnscopedPrincipal(service(name))
    );
    assert!(AutomationRole::PolicyDrill.grants(&service(name)).is_ok());
}

#[test]
fn every_grant_is_a_permission_key_and_every_role_says_what_it_is_for() {
    let mut descriptions = Vec::new();
    for role in AutomationRole::ALL {
        for grant in role.grants(&service("users")).unwrap() {
            assert!(PermissionGrant::parse(&grant).is_ok(), "{grant}");
        }
        descriptions.push(role.description());
    }
    assert_eq!(
        descriptions,
        [
            "Registers the routes and the upstream of one service.",
            "Starts a policy resync and reads the policy status.",
        ]
    );
}
