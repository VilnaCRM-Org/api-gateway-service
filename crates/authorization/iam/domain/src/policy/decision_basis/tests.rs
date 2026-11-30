use std::collections::BTreeMap;

use super::{DecisionBasis, RoleBasis};
use crate::policy::compiled_role_set::{CompiledRoleSet, GrantStatus};
use crate::policy::decision_policy::RoleAssignment;
use crate::policy::subject_policy::SubjectPolicy;
use crate::value_object::assignment_scope::AssignmentScope;
use crate::value_object::entity_version::EntityVersion;
use crate::value_object::identifier::RoleId;
use crate::value_object::log_epoch::LogEpoch;
use crate::value_object::permission_grant::PermissionGrant;
use crate::value_object::policy_digest_value::PolicyDigestValue;
use crate::value_object::policy_epoch::PolicyEpoch;
use crate::value_object::policy_version::PolicyVersion;
use crate::value_object::relay_epoch::RelayEpoch;
use crate::value_object::subject::SubjectRef;

const ROLE: &str = "0198d1a0-0000-7000-8000-000000000001";
const OTHER_ROLE: &str = "0198d1a0-0000-7000-8000-000000000002";
const ACTOR: &str = "0198d1a0-0000-7000-8000-0000000000aa";

fn epoch(version: i64, catalog_epoch: i64) -> PolicyEpoch {
    PolicyEpoch::new(
        PolicyVersion::new(version).unwrap(),
        PolicyDigestValue::new(&[1; PolicyDigestValue::LENGTH]).unwrap(),
        LogEpoch::new(0).unwrap(),
        RelayEpoch::new(0).unwrap(),
        catalog_epoch,
    )
    .unwrap()
}

fn role() -> RoleId {
    RoleId::parse(ROLE).unwrap()
}

fn other_role() -> RoleId {
    RoleId::parse(OTHER_ROLE).unwrap()
}

fn actor() -> SubjectRef {
    SubjectRef::user(shared_domain::Uuid::parse(ACTOR).unwrap())
}

fn granting(key: &str) -> CompiledRoleSet {
    CompiledRoleSet::compile(vec![(
        PermissionGrant::parse(key).unwrap(),
        GrantStatus::Active,
    )])
}

/// The actor holds `role` globally, and the role grants `key`.
fn policy(version: i64, catalog_epoch: i64, key: &str) -> SubjectPolicy {
    SubjectPolicy::new(
        epoch(version, catalog_epoch),
        vec![RoleAssignment::new(role(), AssignmentScope::Global, None)],
        BTreeMap::from([(role(), granting(key))]),
    )
}

fn role_basis(id: RoleId, version: Option<i64>) -> RoleBasis {
    RoleBasis {
        role_id: id,
        version: version.map(|value| EntityVersion::new(value).unwrap()),
    }
}

#[test]
fn the_basis_keeps_the_actor_the_policy_and_the_roles_in_order() {
    let basis = DecisionBasis::new(actor(), policy(4, 0, "iam:grant:*"))
        .with_role(role_basis(other_role(), Some(2)))
        .with_role(role_basis(role(), None));

    assert_eq!(basis.actor(), &actor());
    assert_eq!(basis.policy(), &policy(4, 0, "iam:grant:*"));
    assert_eq!(
        basis.roles(),
        &[role_basis(other_role(), Some(2)), role_basis(role(), None)]
    );
    assert_eq!(basis.decided_version(), PolicyVersion::new(4).unwrap());
}

#[test]
fn the_basis_is_current_only_at_the_version_it_was_decided_at() {
    let basis = DecisionBasis::new(actor(), policy(4, 0, "iam:grant:*"));

    assert!(basis.is_current_at(PolicyVersion::new(4).unwrap()));
    assert!(!basis.is_current_at(PolicyVersion::new(5).unwrap()));
    assert!(!basis.is_current_at(PolicyVersion::new(3).unwrap()));
}

#[test]
fn a_later_policy_version_with_the_same_rights_confirms_the_basis() {
    let basis = DecisionBasis::new(actor(), policy(4, 1, "iam:grant:*"))
        .with_role(role_basis(other_role(), Some(2)));

    assert!(basis.is_confirmed_by(
        &policy(9, 1, "iam:grant:*"),
        &[role_basis(other_role(), Some(2))]
    ));
}

#[test]
fn a_changed_grant_of_a_role_of_the_actor_refutes_the_basis() {
    let basis = DecisionBasis::new(actor(), policy(4, 1, "iam:grant:*"));

    assert!(!basis.is_confirmed_by(&policy(5, 1, "iam:grant:other"), &[]));
}

#[test]
fn a_changed_assignment_of_the_actor_refutes_the_basis() {
    let basis = DecisionBasis::new(actor(), policy(4, 1, "iam:grant:*"));
    let revoked = SubjectPolicy::new(
        epoch(5, 1),
        Vec::new(),
        BTreeMap::from([(role(), granting("iam:grant:*"))]),
    );

    assert!(!basis.is_confirmed_by(&revoked, &[]));
}

#[test]
fn a_new_catalogue_epoch_refutes_the_basis() {
    let basis = DecisionBasis::new(actor(), policy(4, 1, "iam:grant:*"));

    assert!(!basis.is_confirmed_by(&policy(5, 2, "iam:grant:*"), &[]));
}

#[test]
fn a_changed_or_deleted_role_that_the_verdict_read_refutes_the_basis() {
    let basis = DecisionBasis::new(actor(), policy(4, 1, "iam:grant:*"))
        .with_role(role_basis(other_role(), Some(2)));
    let current = policy(5, 1, "iam:grant:*");

    assert!(!basis.is_confirmed_by(&current, &[role_basis(other_role(), Some(3))]));
    assert!(!basis.is_confirmed_by(&current, &[role_basis(other_role(), None)]));
    assert!(!basis.is_confirmed_by(&current, &[]));
}
