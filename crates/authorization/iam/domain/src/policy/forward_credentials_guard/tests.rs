use std::collections::BTreeMap;
use std::time::SystemTime;

use rstest::rstest;

use super::{ForwardCredentialsGuard, ForwardCredentialsRefused};
use crate::policy::compiled_role_set::CompiledRoleSet;
use crate::policy::decision_policy::RoleAssignment;
use crate::policy::subject_policy::SubjectPolicy;
use crate::upstream::settings::{UpstreamFields, UpstreamProtocol, UpstreamSettingsDraft};
use crate::value_object::assignment_scope::AssignmentScope;
use crate::value_object::identifier::RoleId;
use crate::value_object::log_epoch::LogEpoch;
use crate::value_object::permission_grant::PermissionGrant;
use crate::value_object::permission_grant_set::PermissionGrantSet;
use crate::value_object::policy_digest_value::PolicyDigestValue;
use crate::value_object::policy_epoch::PolicyEpoch;
use crate::value_object::policy_version::PolicyVersion;
use crate::value_object::relay_epoch::RelayEpoch;

const ROLE: &str = "0198d1a0-0000-7000-8000-000000000001";

fn held(grants: &[&str]) -> CompiledRoleSet {
    CompiledRoleSet::from_active(
        &PermissionGrantSet::new(
            grants
                .iter()
                .map(|grant| PermissionGrant::parse(grant).unwrap()),
        )
        .unwrap(),
    )
}

fn policy(grants: &[&str], scope: AssignmentScope) -> SubjectPolicy {
    let role = RoleId::parse(ROLE).unwrap();
    let epoch = PolicyEpoch::new(
        PolicyVersion::new(1).unwrap(),
        PolicyDigestValue::new(&[1; PolicyDigestValue::LENGTH]).unwrap(),
        LogEpoch::new(0).unwrap(),
        RelayEpoch::new(0).unwrap(),
        0,
    )
    .unwrap();
    SubjectPolicy::new(
        epoch,
        vec![RoleAssignment::new(role, scope, None)],
        BTreeMap::from([(role, held(grants))]),
    )
}

fn settings(forward_credentials: bool) -> UpstreamFields {
    draft_fields(forward_credentials, |_| {})
}

fn draft_fields(
    forward_credentials: bool,
    change: impl FnOnce(&mut UpstreamSettingsDraft),
) -> UpstreamFields {
    let mut draft = UpstreamSettingsDraft {
        namespace: "platform".to_owned(),
        service_name: "core-service".to_owned(),
        catalog_service: "core".to_owned(),
        port: 8080,
        protocol: UpstreamProtocol::H2c,
        forward_credentials,
        connect_timeout_ms: 1_000,
        response_timeout_ms: 30_000,
        concurrency_limit: 256,
        retry_budget_percent: 20,
        outlier_threshold: 5,
    };
    change(&mut draft);
    UpstreamFields::new("core", &draft).unwrap()
}

#[rstest]
#[case::forwarding(true, true)]
#[case::not_forwarding(false, false)]
fn a_creation_needs_the_key_only_when_it_forwards_the_credentials(
    #[case] forward: bool,
    #[case] needed: bool,
) {
    assert_eq!(
        ForwardCredentialsGuard::needs_key_on_create(settings(forward).settings()),
        needed
    );
}

#[rstest]
#[case::turned_on(false, true, true)]
#[case::turned_off(true, false, false)]
#[case::stays_on(true, true, false)]
#[case::stays_off(false, false, false)]
fn an_update_that_keeps_the_destination_needs_the_key_only_when_it_turns_the_setting_on(
    #[case] before: bool,
    #[case] after: bool,
    #[case] needed: bool,
) {
    assert_eq!(
        ForwardCredentialsGuard::needs_key_on_update(
            settings(before).settings(),
            settings(after).settings()
        ),
        needed
    );
}

#[rstest]
#[case::namespace(|draft: &mut UpstreamSettingsDraft| draft.namespace = "other".to_owned())]
#[case::service_name(|draft: &mut UpstreamSettingsDraft| draft.service_name = "other-service".to_owned())]
#[case::port(|draft: &mut UpstreamSettingsDraft| draft.port = 9090)]
#[case::protocol(|draft: &mut UpstreamSettingsDraft| draft.protocol = UpstreamProtocol::Http1)]
#[case::catalog_service(|draft: &mut UpstreamSettingsDraft| draft.catalog_service = "other".to_owned())]
fn retargeting_an_upstream_that_forwards_needs_the_key(
    #[case] change: fn(&mut UpstreamSettingsDraft),
) {
    assert!(ForwardCredentialsGuard::needs_key_on_update(
        settings(true).settings(),
        draft_fields(true, change).settings()
    ));
}

#[rstest]
#[case::connect_timeout(|draft: &mut UpstreamSettingsDraft| draft.connect_timeout_ms = 2_000)]
#[case::concurrency(|draft: &mut UpstreamSettingsDraft| draft.concurrency_limit = 128)]
fn tuning_an_upstream_that_forwards_needs_no_key(#[case] change: fn(&mut UpstreamSettingsDraft)) {
    assert!(!ForwardCredentialsGuard::needs_key_on_update(
        settings(true).settings(),
        draft_fields(true, change).settings()
    ));
}

#[rstest]
#[case::holder(&["iam:upstream:credentials"], AssignmentScope::Global, true)]
#[case::route_keys_only(&["iam:route:*", "iam:route:anonymous"], AssignmentScope::Global, false)]
#[case::nothing(&[], AssignmentScope::Global, false)]
fn the_policy_of_an_actor_needs_the_credentials_key(
    #[case] grants: &[&str],
    #[case] scope: AssignmentScope,
    #[case] allowed: bool,
) {
    let result =
        ForwardCredentialsGuard::check_policy(&policy(grants, scope), SystemTime::UNIX_EPOCH);

    if allowed {
        assert_eq!(result, Ok(()));
    } else {
        assert_eq!(result, Err(ForwardCredentialsRefused));
    }
}

#[test]
fn the_refusal_has_a_code_and_a_message() {
    assert_eq!(
        ForwardCredentialsRefused::CODE,
        "forward_credentials_forbidden"
    );
    assert!(
        ForwardCredentialsRefused
            .to_string()
            .contains("iam:upstream:credentials")
    );
}
