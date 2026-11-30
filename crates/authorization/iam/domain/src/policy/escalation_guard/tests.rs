use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use rstest::rstest;

use super::{EscalationDenied, EscalationGuard, GrantedKey, GrantedKind};
use crate::policy::compiled_role_set::CompiledRoleSet;
use crate::policy::decision_policy::RoleAssignment;
use crate::policy::platform_administrator::PlatformAdministrator;
use crate::policy::subject_policy::SubjectPolicy;
use crate::value_object::assignment_scope::AssignmentScope;
use crate::value_object::identifier::{ProjectId, RoleId};
use crate::value_object::log_epoch::LogEpoch;
use crate::value_object::permission_grant::PermissionGrant;
use crate::value_object::permission_grant_set::PermissionGrantSet;
use crate::value_object::policy_digest_value::PolicyDigestValue;
use crate::value_object::policy_epoch::PolicyEpoch;
use crate::value_object::policy_version::PolicyVersion;
use crate::value_object::relay_epoch::RelayEpoch;
use crate::value_object::reserved_permission::ReservedPermission;
use crate::value_object::service_name::ServiceName;
use crate::value_object::subject::SubjectRef;

const ROLE: &str = "0198d1a0-0000-7000-8000-000000000001";
const PROJECT: &str = "0198d1a0-0000-7000-8000-0000000000aa";
const USER: &str = "0198d1a0-0000-7000-8000-0000000000b1";
const OTHER: &str = "0198d1a0-0000-7000-8000-0000000000b2";

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn epoch() -> PolicyEpoch {
    PolicyEpoch::new(
        PolicyVersion::new(1).unwrap(),
        PolicyDigestValue::new(&[1; PolicyDigestValue::LENGTH]).unwrap(),
        LogEpoch::new(0).unwrap(),
        RelayEpoch::new(0).unwrap(),
        0,
    )
    .unwrap()
}

/// The policy of an actor that holds `grants` through one assignment in `scope`.
fn policy(grants: &[&str], scope: AssignmentScope) -> SubjectPolicy {
    let role = RoleId::parse(ROLE).unwrap();
    let set = CompiledRoleSet::from_active(
        &PermissionGrantSet::new(
            grants
                .iter()
                .map(|grant| PermissionGrant::parse(grant).unwrap()),
        )
        .unwrap(),
    );
    SubjectPolicy::new(
        epoch(),
        vec![RoleAssignment::new(role, scope, None)],
        BTreeMap::from([(role, set)]),
    )
}

fn global(grants: &[&str]) -> SubjectPolicy {
    policy(grants, AssignmentScope::Global)
}

fn plain(name: &str) -> GrantedKey {
    GrantedKey::new(service(name), GrantedKind::Plain)
}

fn sensitive(name: &str) -> GrantedKey {
    GrantedKey::new(service(name), GrantedKind::Sensitive)
}

fn wildcard(name: &str) -> GrantedKey {
    GrantedKey::new(service(name), GrantedKind::Wildcard)
}

fn reserved(key: &str) -> ReservedPermission {
    ReservedPermission::parse(key).unwrap()
}

fn missing(key: &str) -> Result<(), EscalationDenied> {
    Err(EscalationDenied::Missing { key: reserved(key) })
}

#[test]
fn a_grant_is_reduced_to_its_service_and_what_it_needs_besides() {
    let exact = PermissionGrant::parse("rest:core:GET /users").unwrap();
    let pattern = PermissionGrant::parse("rest:core:*").unwrap();
    let reserved = PermissionGrant::parse("iam:audit:read").unwrap();

    assert_eq!(GrantedKey::of(&exact, false), plain("core"));
    assert_eq!(GrantedKey::of(&exact, true), sensitive("core"));
    assert_eq!(GrantedKey::of(&pattern, true), wildcard("core"));
    assert_eq!(
        GrantedKey::of(&reserved, false),
        GrantedKey::of_reserved(ReservedPermission::AuditRead)
    );
    assert_eq!(GrantedKey::of(&reserved, true).service(), &service("iam"));
    assert_eq!(GrantedKey::of(&reserved, true).kind(), GrantedKind::Plain);
    assert_eq!(
        GrantedKey::of(&reserved, false).reserved(),
        Some(&ReservedPermission::AuditRead)
    );
    assert_eq!(GrantedKey::of(&exact, false).reserved(), None);
    assert_eq!(GrantedKey::of(&pattern, false).reserved(), None);
    assert_eq!(plain("core").service(), &service("core"));
    assert_eq!(sensitive("core").kind(), GrantedKind::Sensitive);
}

#[test]
fn the_grants_need_each_key_once_in_order() {
    let required = EscalationGuard::required(&[
        plain("core"),
        sensitive("core"),
        wildcard("payment"),
        plain("core"),
    ]);

    let texts: Vec<String> = required.iter().map(ToString::to_string).collect();
    assert_eq!(
        texts,
        [
            "iam:grant:core",
            "iam:grant:sensitive",
            "iam:grant:payment",
            "iam:grant:wildcard"
        ]
    );
}

#[rstest]
#[case::service_key(&["iam:grant:core"], true)]
#[case::global_key(&["iam:grant:*"], true)]
#[case::other_service(&["iam:grant:payment"], false)]
#[case::sensitive_only(&["iam:grant:sensitive"], false)]
#[case::nothing(&[], false)]
fn a_plain_key_needs_the_grant_key_of_its_service_or_the_global_one(
    #[case] held: &[&str],
    #[case] allowed: bool,
) {
    let result = EscalationGuard::check(&global(held), now(), &[plain("core")]);

    if allowed {
        assert_eq!(result, Ok(()));
    } else {
        assert!(result.is_err());
    }
}

#[test]
fn a_grant_key_held_only_at_project_scope_grants_nothing() {
    let project = ProjectId::parse(PROJECT).unwrap();
    let held = policy(&["iam:grant:core"], AssignmentScope::Project(project));

    let result = EscalationGuard::check(&held, now(), &[plain("core")]);

    assert_eq!(result, missing("iam:grant:core"));
}

#[test]
fn a_sensitive_key_also_needs_the_sensitive_grant_key() {
    let without = global(&["iam:grant:core"]);
    let with = global(&["iam:grant:core", "iam:grant:sensitive"]);

    assert_eq!(
        EscalationGuard::check(&without, now(), &[sensitive("core")]),
        missing("iam:grant:sensitive")
    );
    assert_eq!(
        EscalationGuard::check(&with, now(), &[sensitive("core")]),
        Ok(())
    );
}

#[test]
fn a_wildcard_also_needs_the_wildcard_grant_key() {
    let without = global(&["iam:grant:*", "iam:grant:sensitive"]);
    let with = global(&["iam:grant:*", "iam:grant:wildcard"]);

    assert_eq!(
        EscalationGuard::check(&without, now(), &[wildcard("core")]),
        missing("iam:grant:wildcard")
    );
    assert_eq!(
        EscalationGuard::check(&with, now(), &[wildcard("core")]),
        Ok(())
    );
}

#[test]
fn a_reserved_key_belongs_to_iam_and_needs_the_iam_grant_key() {
    let core_only = global(&["iam:grant:core", "iam:audit:read"]);
    let everything = global(&["iam:grant:*", "iam:audit:read"]);
    let iam_key = [granted_reserved("iam:audit:read")];

    assert_eq!(
        EscalationGuard::check(&core_only, now(), &iam_key),
        missing("iam:grant:iam")
    );
    assert_eq!(EscalationGuard::check(&everything, now(), &iam_key), Ok(()));
}

fn granted_reserved(key: &str) -> GrantedKey {
    GrantedKey::of(&PermissionGrant::parse(key).unwrap(), false)
}

#[test]
fn a_reserved_key_needs_the_iam_grant_key_then_the_key_itself() {
    let required = EscalationGuard::required(&[
        granted_reserved("iam:upstream:credentials"),
        granted_reserved("iam:audit:read"),
        granted_reserved("iam:upstream:credentials"),
    ]);

    let texts: Vec<String> = required.iter().map(ToString::to_string).collect();
    assert_eq!(
        texts,
        [
            "iam:grant:iam",
            "iam:upstream:credentials",
            "iam:audit:read"
        ]
    );
}

#[rstest]
#[case::grant_key_only("iam:upstream:credentials", &["iam:grant:iam"], Some("iam:upstream:credentials"))]
#[case::global_grant_key_only("iam:route:anonymous", &["iam:grant:*"], Some("iam:route:anonymous"))]
#[case::other_reserved_key("iam:audit:read", &["iam:grant:iam", "iam:revoke:global"], Some("iam:audit:read"))]
#[case::held_key_without_grant_key("iam:upstream:credentials", &["iam:upstream:credentials"], Some("iam:grant:iam"))]
#[case::both("iam:upstream:credentials", &["iam:grant:iam", "iam:upstream:credentials"], None)]
#[case::both_global("iam:route:anonymous", &["iam:grant:*", "iam:route:anonymous"], None)]
#[case::route_wildcard_covers_a_service("iam:route:core", &["iam:grant:iam", "iam:route:*"], None)]
#[case::route_wildcard_not_iam("iam:route:iam", &["iam:grant:iam", "iam:route:*"], Some("iam:route:iam"))]
#[case::route_service_not_wildcard("iam:route:*", &["iam:grant:iam", "iam:route:core"], Some("iam:route:*"))]
#[case::route_other_service("iam:route:core", &["iam:grant:iam", "iam:route:payment"], Some("iam:route:core"))]
#[case::route_anonymous_not_by_wildcard("iam:route:anonymous", &["iam:grant:iam", "iam:route:*"], Some("iam:route:anonymous"))]
#[case::grant_wildcard_covers_a_service("iam:grant:core", &["iam:grant:*"], None)]
#[case::grant_service_not_wildcard("iam:grant:*", &["iam:grant:iam"], Some("iam:grant:*"))]
#[case::grant_iam_covers_itself("iam:grant:iam", &["iam:grant:iam"], None)]
#[case::spec_wildcard_covers_a_service("iam:spec:core", &["iam:grant:iam", "iam:spec:*"], None)]
#[case::validate_wildcard_covers_a_service("iam:validate:core", &["iam:grant:iam", "iam:validate:*"], None)]
#[case::sensitive_grant_key("iam:grant:sensitive", &["iam:grant:iam"], Some("iam:grant:sensitive"))]
fn a_reserved_key_is_handed_out_only_by_an_actor_that_holds_it(
    #[case] granted: &str,
    #[case] held: &[&str],
    #[case] lacking: Option<&str>,
) {
    let result = EscalationGuard::check(&global(held), now(), &[granted_reserved(granted)]);

    assert_eq!(result, lacking.map_or(Ok(()), missing));
}

#[test]
fn a_reserved_key_held_only_at_project_scope_does_not_count() {
    let project = ProjectId::parse(PROJECT).unwrap();
    let role = RoleId::parse(ROLE).unwrap();
    let other = RoleId::parse(OTHER).unwrap();
    let compiled = |grants: &[&str]| {
        CompiledRoleSet::from_active(
            &PermissionGrantSet::new(
                grants
                    .iter()
                    .map(|grant| PermissionGrant::parse(grant).unwrap()),
            )
            .unwrap(),
        )
    };
    let held = SubjectPolicy::new(
        epoch(),
        vec![
            RoleAssignment::new(role, AssignmentScope::Global, None),
            RoleAssignment::new(other, AssignmentScope::Project(project), None),
        ],
        BTreeMap::from([
            (role, compiled(&["iam:grant:iam"])),
            (other, compiled(&["iam:upstream:credentials"])),
        ]),
    );

    let result = EscalationGuard::check(
        &held,
        now(),
        &[granted_reserved("iam:upstream:credentials")],
    );

    assert_eq!(result, missing("iam:upstream:credentials"));
}

#[test]
fn the_platform_administrator_hands_out_every_reserved_key() {
    let admin = global(&PlatformAdministrator::GRANTS);
    let granted: Vec<GrantedKey> = [
        "iam:validate:core",
        "iam:validate:*",
        "iam:grant:core",
        "iam:grant:*",
        "iam:grant:sensitive",
        "iam:grant:wildcard",
        "iam:spec:core",
        "iam:spec:*",
        "iam:audit:read",
        "iam:revoke:sessions",
        "iam:revoke:global",
        "iam:policy:resync",
        "iam:route:anonymous",
        "iam:route:core",
        "iam:route:*",
        "iam:upstream:credentials",
    ]
    .into_iter()
    .map(granted_reserved)
    .collect();

    assert_eq!(EscalationGuard::check(&admin, now(), &granted), Ok(()));
}

#[test]
fn an_empty_grant_list_needs_nothing() {
    assert_eq!(EscalationGuard::check(&global(&[]), now(), &[]), Ok(()));
}

#[test]
fn the_first_missing_key_is_reported() {
    let result = EscalationGuard::check(
        &global(&["iam:grant:core"]),
        now(),
        &[plain("core"), plain("payment"), wildcard("payment")],
    );

    assert_eq!(result, missing("iam:grant:payment"));
}

#[test]
fn an_actor_cannot_act_on_its_own_assignment() {
    let actor = SubjectRef::user(shared_domain::Uuid::parse(USER).unwrap());
    let other = SubjectRef::user(shared_domain::Uuid::parse(OTHER).unwrap());

    assert_eq!(
        EscalationGuard::check_subject(&actor, &actor),
        Err(EscalationDenied::OwnAssignment)
    );
    assert_eq!(EscalationGuard::check_subject(&actor, &other), Ok(()));
}

#[test]
fn a_refusal_names_its_code_and_what_is_missing() {
    assert_eq!(EscalationDenied::CODE, "escalation.denied");
    assert!(
        EscalationDenied::OwnAssignment
            .to_string()
            .contains("its own assignment")
    );
    assert!(
        missing("iam:grant:core")
            .unwrap_err()
            .to_string()
            .contains("iam:grant:core")
    );
}
