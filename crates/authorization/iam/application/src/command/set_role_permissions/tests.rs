use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, AssignmentScope, AuditOutcome, AuditSummary, ChangeId, ChangeStatement,
    DecisionEffect, EntityVersion, GraphQlPermission, GraphQlPermissionRepository, IamUnitOfWork,
    IdempotencyKey, IdempotencyRequest, PermissionFlags, PermissionGrant, PermissionGrantSet,
    PermissionId, PermissionKey, RequestDigest, RestPermission, RestPermissionRepository, RoleId,
    RoleKind, RoleName, RoleParts, RoleRepository, SubjectRef, UserRoleId, UserRoleParts,
};
use shared_application::http::Violation;
use shared_domain::{Command as _, CommandHandler as _, Uuid};
use test_support::clock::FixedClock;
use test_support::graphql_permission::FakeGraphQlPermissionRepository;
use test_support::id::SequenceUuidGenerator;
use test_support::rest_permission::FakeRestPermissionRepository;
use test_support::role::FakeRoleRepository;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::user_role::FakeUserRoleRepository;

use super::{SetRolePermissionsCommand, SetRolePermissionsCommandHandler, SetRolePermissionsReads};
use crate::error::IamError;
use crate::rejected_attempt_fixtures::FakeRejectedAttemptLog;

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";
const ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

fn actor() -> ActorRef {
    ActorRef::User(Uuid::parse(USER).unwrap())
}

fn grant(text: &str) -> PermissionGrant {
    PermissionGrant::parse(text).unwrap()
}

fn stored(kind: RoleKind, version: i64, grants: &[&str]) -> RoleParts {
    RoleParts {
        id: RoleId::parse(ROLE).unwrap(),
        name: RoleName::new("Billing".to_owned()).unwrap(),
        description: None,
        kind,
        grants: PermissionGrantSet::new(grants.iter().map(|text| grant(text))).unwrap(),
        version: EntityVersion::new(version).unwrap(),
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
        deleted_at: None,
    }
}

fn command(expected: i64, keys: &[&str]) -> SetRolePermissionsCommand {
    SetRolePermissionsCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        role_id: RoleId::parse(ROLE).unwrap(),
        actor: actor(),
        expected: EntityVersion::new(expected).unwrap(),
        keys: keys.iter().map(|text| (*text).to_owned()).collect(),
        idempotency: None,
    }
}

/// The catalogues of the world: `billing` holds one active and one inactive REST operation and one
/// active GraphQL field; `orders` holds one active REST operation.
struct World {
    graphql: FakeGraphQlPermissionRepository,
    rest: FakeRestPermissionRepository,
    unit_of_work: Arc<FakeIamUnitOfWork>,
    attempts: Arc<FakeRejectedAttemptLog>,
    assignments: Vec<UserRoleParts>,
}

impl World {
    fn new() -> Self {
        let world = Self {
            graphql: FakeGraphQlPermissionRepository::new(),
            rest: FakeRestPermissionRepository::new(),
            unit_of_work: Arc::new(FakeIamUnitOfWork::new()),
            attempts: Arc::new(FakeRejectedAttemptLog::new()),
            assignments: Vec::new(),
        };
        world.rest_entry(1, "rest:billing:GET /invoices", true);
        world.rest_entry(2, "rest:billing:DELETE /invoices/{}", false);
        world.rest_entry(3, "rest:orders:GET /orders", true);
        world.graphql_entry(4, "gql:billing:Query.invoices");
        world
    }

    fn rest_entry(&self, number: u8, text: &str, active: bool) {
        let id = PermissionId::parse(&format!("0190f2a8-7b3c-7d4e-8f12-1234567890{number:02x}"))
            .unwrap();
        let mut entry = RestPermission::create(
            id,
            PermissionKey::parse(text).unwrap(),
            PermissionFlags::NONE,
        )
        .unwrap();
        if !active {
            entry.deactivate();
        }
        self.rest.insert(&entry).unwrap();
    }

    fn graphql_entry(&self, number: u8, text: &str) {
        let id = PermissionId::parse(&format!("0190f2a8-7b3c-7d4e-8f12-1234567890{number:02x}"))
            .unwrap();
        let entry = GraphQlPermission::create(
            id,
            PermissionKey::parse(text).unwrap(),
            PermissionFlags::NONE,
        )
        .unwrap();
        self.graphql.insert(&entry).unwrap();
    }

    fn handler(
        self,
        roles: Vec<RoleParts>,
    ) -> (SetRolePermissionsCommandHandler, Arc<FakeIamUnitOfWork>) {
        let unit_of_work = Arc::clone(&self.unit_of_work);
        let roles: Arc<dyn RoleRepository> = Arc::new(FakeRoleRepository::holding(roles));
        let graphql: Arc<dyn GraphQlPermissionRepository> = Arc::new(self.graphql);
        let rest: Arc<dyn RestPermissionRepository> = Arc::new(self.rest);
        let work: Arc<dyn IamUnitOfWork> = self.unit_of_work;
        let handler = SetRolePermissionsCommandHandler::new(
            SetRolePermissionsReads {
                roles,
                graphql_permissions: graphql,
                rest_permissions: rest,
                rejected_attempts: self.attempts,
                user_roles: Arc::new(FakeUserRoleRepository::holding(self.assignments)),
            },
            work,
            Arc::new(FixedClock::at(at())),
            Arc::new(SequenceUuidGenerator::starting_at(1)),
        );
        (handler, unit_of_work)
    }
}

fn violations(error: IamError) -> Vec<Violation> {
    let IamError::Invalid(violations) = error else {
        panic!("invalid values expected: {error:?}");
    };
    violations
}

fn paths(violations: &[Violation]) -> Vec<&str> {
    violations
        .iter()
        .map(|violation| violation.property_path.as_str())
        .collect()
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(SetRolePermissionsCommand::NAME, "SetRolePermissionsCommand");
}

#[tokio::test]
async fn keys_of_two_services_replace_the_grants_in_one_guarded_update_that_affects_decisions() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(
            1,
            &[
                "rest:orders:GET /orders",
                "gql:billing:Query.invoices",
                "rest:billing:GET /invoices",
            ],
        ))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    assert_eq!(committed.len(), 1);
    let parts = committed[0].parts();
    assert_eq!(parts.effect, DecisionEffect::Affected);
    assert_eq!(parts.entity_version, EntityVersion::new(2).unwrap());
    let [ChangeStatement::SaveRole(statement)] = parts.statements.as_slice() else {
        panic!("one role update expected: {:?}", parts.statements);
    };
    assert_eq!(statement.expected(), Some(EntityVersion::INITIAL));
    assert_eq!(statement.role().grants.len(), 3);
    assert_eq!(statement.role().version, EntityVersion::new(2).unwrap());
    assert_eq!(statement.role().updated_at, at());
    assert_eq!(statement.actor(), &actor());
    let types: Vec<&str> = parts
        .events
        .iter()
        .map(|event| event.parts().event_type.as_str())
        .collect();
    assert_eq!(types, ["iam.role_permissions.changed"]);
}

#[tokio::test]
async fn the_replacement_carries_the_added_and_the_removed_keys_in_its_event() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        3,
        &["rest:orders:GET /orders", "rest:billing:GET /invoices"],
    )]);

    handler
        .handle(command(
            3,
            &["rest:billing:GET /invoices", "gql:billing:Query.invoices"],
        ))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let [ChangeStatement::SaveRole(statement)] = committed[0].parts().statements.as_slice() else {
        panic!("one role update expected");
    };
    let kept: Vec<String> = statement
        .role()
        .grants
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        kept,
        ["rest:billing:GET /invoices", "gql:billing:Query.invoices"]
    );
    let event = format!("{:?}", committed[0].parts().events[0]);
    assert!(event.contains("gql:billing:Query.invoices"), "{event}");
    assert!(event.contains("rest:orders:GET /orders"), "{event}");
}

#[tokio::test]
async fn an_empty_replacement_removes_every_grant() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        2,
        &["rest:billing:GET /invoices"],
    )]);

    handler.handle(command(2, &[])).await.unwrap();

    let committed = unit_of_work.committed();
    let [ChangeStatement::SaveRole(statement)] = committed[0].parts().statements.as_slice() else {
        panic!("one role update expected");
    };
    assert!(statement.role().grants.is_empty());
}

#[tokio::test]
async fn a_repeated_key_counts_once() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(
            1,
            &["rest:billing:GET /invoices", "rest:billing:GET /invoices"],
        ))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let [ChangeStatement::SaveRole(statement)] = committed[0].parts().statements.as_slice() else {
        panic!("one role update expected");
    };
    assert_eq!(statement.role().grants.len(), 1);
}

#[tokio::test]
async fn a_wildcard_of_a_service_with_a_catalogue_is_audited_as_covering_future_elements() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(1, &["gql:billing:*", "rest:orders:GET *"]))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let audit = committed[0].parts().audit.parts();
    let after = audit.after.as_ref().map(AuditSummary::as_str).unwrap();
    assert_eq!(
        after,
        "grants=2 added=2 removed=0 version=2 coversFutureElements=true wildcards=2 [gql:billing:*,rest:orders:GET *]"
    );
}

#[tokio::test]
async fn an_audit_record_that_adds_no_wildcard_does_not_cover_future_elements() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(1, &["rest:billing:GET /invoices"]))
        .await
        .unwrap();

    let committed = unit_of_work.committed();
    let audit = committed[0].parts().audit.parts();
    assert_eq!(audit.action.as_str(), "role.permissions.set");
    assert_eq!(audit.outcome, AuditOutcome::Committed);
    assert_eq!(audit.actor, actor());
    assert_eq!(audit.target.target_type(), "role");
    assert_eq!(audit.target.target_id(), ROLE);
    assert_eq!(audit.occurred_at, at());
    assert_eq!(
        audit.before.as_ref().map(AuditSummary::as_str),
        Some("grants=0 version=1")
    );
    assert_eq!(
        audit.after.as_ref().map(AuditSummary::as_str),
        Some("grants=1 added=1 removed=0 version=2")
    );
}

#[tokio::test]
async fn the_audit_record_lists_the_first_wildcards_and_counts_them_all() {
    let keys: Vec<String> = (0..20)
        .map(|number| format!("gql:billing:Type{number}.*"))
        .collect();
    let texts: Vec<&str> = keys.iter().map(String::as_str).collect();
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler.handle(command(1, &texts)).await.unwrap();

    let committed = unit_of_work.committed();
    let after = committed[0].parts().audit.parts().after.as_ref().unwrap();
    assert!(
        after.as_str().contains("wildcards=20 ["),
        "{}",
        after.as_str()
    );
    assert!(after.as_str().contains("gql:billing:Type0.*"));
    assert!(!after.as_str().contains("gql:billing:Type9.*"));
}

#[tokio::test]
async fn a_system_role_is_forbidden_and_nothing_is_committed() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::System,
        1,
        &["rest:billing:GET /invoices"],
    )]);

    let error = handler
        .handle(command(1, &["rest:orders:GET /orders"]))
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Forbidden), "{error:?}");
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn the_refusal_of_a_system_role_is_offered_to_the_buffer_of_rejected_attempts() {
    let world = World::new();
    let attempts = Arc::clone(&world.attempts);
    let (handler, _unit_of_work) = world.handler(vec![stored(RoleKind::System, 1, &[])]);

    handler.handle(command(1, &[])).await.unwrap_err();

    let offered = attempts.offered();
    let [attempt] = offered.as_slice() else {
        panic!("one rejected attempt expected: {offered:?}");
    };
    assert_eq!(attempt.actor, actor());
    assert_eq!(attempt.action.as_str(), "role.permissions.set");
    assert_eq!(attempt.reason.as_str(), "system_role");
    assert_eq!(attempt.target.target_id(), ROLE);
    assert_eq!(attempt.occurred_at, at());
}

#[tokio::test]
async fn a_custom_role_offers_no_rejected_attempt() {
    let world = World::new();
    let attempts = Arc::clone(&world.attempts);
    let (handler, _unit_of_work) = world.handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler.handle(command(1, &[])).await.unwrap();

    assert_eq!(attempts.offered(), Vec::new());
}

#[tokio::test]
async fn a_system_role_is_forbidden_before_its_keys_are_validated() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::System, 1, &[])]);

    let error = handler
        .handle(command(1, &["rest:billing:GET /missing", "not a key"]))
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Forbidden), "{error:?}");
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_system_role_is_forbidden_even_with_a_stale_version() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::System, 5, &[])]);

    let error = handler.handle(command(1, &[])).await.unwrap_err();

    assert!(matches!(error, IamError::Forbidden), "{error:?}");
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn the_idempotency_key_and_digest_travel_with_the_change() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);
    let request = IdempotencyRequest {
        key: IdempotencyKey::new("grant-billing").unwrap(),
        request_digest: RequestDigest::new(&[7_u8; 32]).unwrap(),
    };
    let command = SetRolePermissionsCommand {
        idempotency: Some(request.clone()),
        ..command(1, &[])
    };

    handler.handle(command).await.unwrap();

    let committed = unit_of_work.committed();
    assert_eq!(committed[0].parts().idempotency, Some(request.clone()));
    assert_eq!(
        committed[0].parts().audit.parts().idempotency_key,
        Some(request.key)
    );
}

#[tokio::test]
async fn one_violation_names_each_key_that_no_active_catalogue_holds() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    let error = handler
        .handle(command(
            1,
            &[
                "rest:billing:GET /invoices",
                "rest:billing:DELETE /invoices/{}",
                "gql:billing:Query.missing",
                "rest:unknown:GET /x",
                "iam:grant:sensitive",
            ],
        ))
        .await
        .unwrap_err();

    let violations = violations(error);
    assert_eq!(paths(&violations), ["keys[1]", "keys[2]", "keys[3]"]);
    assert!(
        violations
            .iter()
            .all(|violation| violation.code == "exists")
    );
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_text_that_is_not_a_grant_is_a_violation_of_its_position() {
    let (handler, _unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    let error = handler
        .handle(command(
            1,
            &[
                "rest:billing:GET /invoices",
                "not a key",
                "rest:orders:GET /missing",
            ],
        ))
        .await
        .unwrap_err();

    let violations = violations(error);
    assert_eq!(paths(&violations), ["keys[1]", "keys[2]"]);
    assert_eq!(violations[0].code, "kind");
    assert_eq!(violations[1].code, "exists");
}

#[tokio::test]
async fn a_wildcard_of_a_service_without_a_catalogue_is_a_violation() {
    let (handler, _unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    let error = handler
        .handle(command(
            1,
            &["gql:billing:*", "gql:nowhere:*", "rest:nowhere:GET *"],
        ))
        .await
        .unwrap_err();

    let violations = violations(error);
    assert_eq!(paths(&violations), ["keys[1]", "keys[2]"]);
    assert_eq!(
        violations[0].message,
        "This service has no permission catalogue."
    );
}

#[tokio::test]
async fn more_than_five_thousand_keys_are_one_violation_of_the_collection() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);
    let keys: Vec<String> = (0..=5_000)
        .map(|n| format!("rest:billing:GET /a{n}"))
        .collect();
    let texts: Vec<&str> = keys.iter().map(String::as_str).collect();

    let error = handler.handle(command(1, &texts)).await.unwrap_err();

    let violations = violations(error);
    assert_eq!(paths(&violations), ["keys"]);
    assert_eq!(violations[0].code, "count");
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_stale_version_is_a_failed_precondition() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 2, &[])]);

    let error = handler.handle(command(1, &[])).await.unwrap_err();

    assert!(matches!(error, IamError::PreconditionFailed));
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn an_unknown_role_is_not_found() {
    let (handler, unit_of_work) = World::new().handler(Vec::new());

    let error = handler.handle(command(1, &[])).await.unwrap_err();

    assert!(matches!(error, IamError::NotFound));
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[tokio::test]
async fn a_failing_role_repository_is_a_storage_error() {
    let world = World::new();
    let work: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(&world.unit_of_work);
    let handler = SetRolePermissionsCommandHandler::new(
        SetRolePermissionsReads {
            roles: Arc::new(FakeRoleRepository::failing()),
            graphql_permissions: Arc::new(world.graphql),
            rest_permissions: Arc::new(world.rest),
            rejected_attempts: world.attempts,
            user_roles: Arc::new(FakeUserRoleRepository::new()),
        },
        work,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );

    let error = handler.handle(command(1, &[])).await.unwrap_err();

    assert!(matches!(error, IamError::Storage(_)));
}

#[tokio::test]
async fn a_failing_catalogue_is_a_storage_error() {
    let world = World::new();
    let work: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(&world.unit_of_work);
    let roles: Arc<dyn RoleRepository> = Arc::new(FakeRoleRepository::holding(vec![stored(
        RoleKind::Custom,
        1,
        &[],
    )]));
    let rest: Arc<dyn RestPermissionRepository> = Arc::new(FakeRestPermissionRepository::failing());
    let handler = SetRolePermissionsCommandHandler::new(
        SetRolePermissionsReads {
            roles: Arc::clone(&roles),
            graphql_permissions: Arc::new(world.graphql),
            rest_permissions: rest,
            rejected_attempts: Arc::<FakeRejectedAttemptLog>::clone(&world.attempts),
            user_roles: Arc::new(FakeUserRoleRepository::new()),
        },
        Arc::clone(&work),
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );
    let wildcard = handler
        .handle(command(1, &["rest:billing:*"]))
        .await
        .unwrap_err();
    let exact = handler
        .handle(command(1, &["rest:billing:GET /invoices"]))
        .await
        .unwrap_err();
    let graphql: Arc<dyn GraphQlPermissionRepository> =
        Arc::new(FakeGraphQlPermissionRepository::failing());
    let failing_graphql = SetRolePermissionsCommandHandler::new(
        SetRolePermissionsReads {
            roles,
            graphql_permissions: Arc::clone(&graphql),
            rest_permissions: Arc::new(world.rest),
            rejected_attempts: world.attempts,
            user_roles: Arc::new(FakeUserRoleRepository::new()),
        },
        work,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );

    let by_graphql = failing_graphql
        .handle(command(1, &["gql:billing:Query.invoices"]))
        .await
        .unwrap_err();
    let graphql_wildcard = failing_graphql
        .handle(command(1, &["rest:nowhere:*"]))
        .await;

    assert!(matches!(wildcard, IamError::Storage(_)));
    assert!(matches!(exact, IamError::Storage(_)));
    assert!(matches!(by_graphql, IamError::Storage(_)));
    assert!(matches!(graphql_wildcard, Err(IamError::Storage(_))));
}

#[tokio::test]
async fn a_failing_unit_of_work_is_a_storage_error() {
    let world = World::new();
    let handler = SetRolePermissionsCommandHandler::new(
        SetRolePermissionsReads {
            roles: Arc::new(FakeRoleRepository::holding(vec![stored(
                RoleKind::Custom,
                1,
                &[],
            )])),
            graphql_permissions: Arc::new(world.graphql),
            rest_permissions: Arc::new(world.rest),
            rejected_attempts: world.attempts,
            user_roles: Arc::new(FakeUserRoleRepository::new()),
        },
        Arc::new(FakeIamUnitOfWork::failing()),
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );

    let error = handler.handle(command(1, &[])).await.unwrap_err();

    assert!(matches!(error, IamError::Storage(_)));
}

#[tokio::test]
async fn the_replacement_asks_for_the_escalation_check_of_the_added_grants() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        1,
        &["rest:orders:GET /orders"],
    )]);

    handler
        .handle(command(
            1,
            &["rest:orders:GET /orders", "rest:billing:GET /invoices"],
        ))
        .await
        .unwrap();

    assert_eq!(
        unit_of_work.committed()[0].guard(),
        Some(&iam_domain::GuardCheck::Grants {
            role_id: RoleId::parse(ROLE).unwrap(),
            grants: vec![PermissionGrant::parse("rest:billing:GET /invoices").unwrap()],
        })
    );
}

#[tokio::test]
async fn the_replacement_asks_for_the_escalation_check_of_a_removed_grant_too() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        1,
        &["rest:orders:GET /orders", "rest:billing:GET /invoices"],
    )]);

    handler
        .handle(command(1, &["rest:orders:GET /orders"]))
        .await
        .unwrap();

    assert_eq!(
        unit_of_work.committed()[0].guard(),
        Some(&iam_domain::GuardCheck::Grants {
            role_id: RoleId::parse(ROLE).unwrap(),
            grants: vec![PermissionGrant::parse("rest:billing:GET /invoices").unwrap()],
        })
    );
}

#[tokio::test]
async fn the_escalation_check_names_each_reserved_key_added_or_removed() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        1,
        &["iam:audit:read", "iam:route:core"],
    )]);

    handler
        .handle(command(1, &["iam:route:core", "iam:upstream:credentials"]))
        .await
        .unwrap();

    assert_eq!(
        unit_of_work.committed()[0].guard(),
        Some(&iam_domain::GuardCheck::Grants {
            role_id: RoleId::parse(ROLE).unwrap(),
            grants: vec![
                PermissionGrant::parse("iam:upstream:credentials").unwrap(),
                PermissionGrant::parse("iam:audit:read").unwrap(),
            ],
        })
    );
}

#[tokio::test]
async fn a_replacement_that_removes_a_key_defaults_to_the_propagated_mode() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        1,
        &["rest:orders:GET /orders", "rest:billing:GET /invoices"],
    )]);

    handler
        .handle(command(1, &["rest:orders:GET /orders"]))
        .await
        .unwrap();

    assert_eq!(unit_of_work.modes(), [iam_domain::WriteMode::Propagated]);
}

#[tokio::test]
async fn a_replacement_that_only_adds_keys_stays_in_the_published_mode() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(
        RoleKind::Custom,
        1,
        &["rest:orders:GET /orders"],
    )]);

    handler
        .handle(command(
            1,
            &["rest:orders:GET /orders", "rest:billing:GET /invoices"],
        ))
        .await
        .unwrap();

    assert_eq!(unit_of_work.modes(), [iam_domain::WriteMode::Published]);
}

#[tokio::test]
async fn every_reserved_form_is_a_valid_grant_key_without_a_catalogue() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);
    let reserved = [
        "iam:audit:read",
        "iam:validate:*",
        "iam:validate:billing",
        "iam:grant:billing",
        "iam:grant:sensitive",
        "iam:grant:wildcard",
        "iam:route:*",
        "iam:route:billing",
        "iam:route:anonymous",
        "iam:spec:billing",
        "iam:upstream:credentials",
    ];

    handler.handle(command(1, &reserved)).await.unwrap();

    let committed = unit_of_work.committed();
    let [ChangeStatement::SaveRole(statement)] = committed[0].parts().statements.as_slice() else {
        panic!("one role update expected");
    };
    assert_eq!(statement.role().grants.len(), reserved.len());
}

#[tokio::test]
async fn an_unknown_iam_form_stays_a_violation() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    let error = handler
        .handle(command(
            1,
            &[
                "iam:audit:read",
                "iam:cache:flush",
                "iam:bogus",
                "iam:spec:Bad Name",
            ],
        ))
        .await
        .unwrap_err();

    assert_eq!(paths(&violations(error)), ["keys[1]", "keys[2]", "keys[3]"]);
    assert_eq!(unit_of_work.committed().len(), 0);
}

/// The assignment number `number` of the role that never expires, or expires at `expires_at`.
fn assignment(number: u32, expires_at: Option<SystemTime>) -> UserRoleParts {
    UserRoleParts {
        id: UserRoleId::parse(&format!("0190f2a8-7b3c-7d4e-8f20-{number:012x}")).unwrap(),
        subject: SubjectRef::user(
            Uuid::parse(&format!("0190f2a8-7b3c-7d4e-8f30-{number:012x}")).unwrap(),
        ),
        role_id: RoleId::parse(ROLE).unwrap(),
        scope: AssignmentScope::Global,
        expires_at: expires_at.map(iam_domain::AssignmentExpiry::restore),
        version: EntityVersion::INITIAL,
        created_by: actor(),
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
        revoked_at: None,
    }
}

fn event_types(unit_of_work: &FakeIamUnitOfWork) -> Vec<String> {
    unit_of_work.committed()[0]
        .parts()
        .events
        .iter()
        .map(|event| event.parts().event_type.as_str().to_owned())
        .collect()
}

#[tokio::test]
async fn adding_a_reserved_key_alerts_once_per_active_assignment_of_the_role() {
    let mut world = World::new();
    let expired = at().checked_sub(Duration::from_secs(1));
    world.assignments = vec![
        assignment(1, None),
        assignment(2, expired),
        assignment(3, None),
    ];
    let (handler, unit_of_work) = world.handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(1, &["iam:upstream:credentials"]))
        .await
        .unwrap();

    assert_eq!(
        event_types(&unit_of_work),
        [
            "iam.role_permissions.changed",
            "iam.privileged_role.assigned",
            "iam.privileged_role.assigned"
        ]
    );
}

#[tokio::test]
async fn adding_a_wildcard_alerts_for_a_holder_of_the_role() {
    let mut world = World::new();
    world.assignments = vec![assignment(1, None)];
    let (handler, unit_of_work) = world.handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(1, &["rest:orders:GET *"]))
        .await
        .unwrap();

    assert_eq!(
        event_types(&unit_of_work),
        [
            "iam.role_permissions.changed",
            "iam.privileged_role.assigned"
        ]
    );
}

#[tokio::test]
async fn a_replacement_that_adds_no_privileged_key_raises_no_alert() {
    let mut world = World::new();
    world.assignments = vec![assignment(1, None)];
    let (handler, unit_of_work) =
        world.handler(vec![stored(RoleKind::Custom, 1, &["iam:audit:read"])]);

    handler
        .handle(command(1, &["iam:audit:read", "rest:orders:GET /orders"]))
        .await
        .unwrap();

    assert_eq!(event_types(&unit_of_work), ["iam.role_permissions.changed"]);
}

#[tokio::test]
async fn a_role_without_an_active_assignment_raises_no_alert() {
    let (handler, unit_of_work) = World::new().handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(1, &["iam:audit:read"]))
        .await
        .unwrap();

    assert_eq!(event_types(&unit_of_work), ["iam.role_permissions.changed"]);
}

#[tokio::test]
async fn the_assignments_of_a_role_are_alerted_across_pages() {
    let mut world = World::new();
    world.assignments = (1..=150).map(|number| assignment(number, None)).collect();
    let (handler, unit_of_work) = world.handler(vec![stored(RoleKind::Custom, 1, &[])]);

    handler
        .handle(command(1, &["iam:upstream:credentials"]))
        .await
        .unwrap();

    let alerts = event_types(&unit_of_work)
        .iter()
        .filter(|event_type| *event_type == "iam.privileged_role.assigned")
        .count();
    assert_eq!(alerts, 150);
}

#[tokio::test]
async fn a_role_with_more_active_assignments_than_one_change_may_alert_is_a_conflict() {
    let mut world = World::new();
    world.assignments = (1..=1_001).map(|number| assignment(number, None)).collect();
    let (handler, unit_of_work) = world.handler(vec![stored(RoleKind::Custom, 1, &[])]);

    let error = handler
        .handle(command(1, &["iam:upstream:credentials"]))
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Conflict), "{error:?}");
    assert_eq!(unit_of_work.committed().len(), 0);
}
