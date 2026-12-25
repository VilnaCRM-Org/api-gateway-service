use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, AssignmentExpiry, AssignmentScope, AutomationRole, ChangeId, ChangeStatement,
    DecisionEffect, EntityVersion, IamChange, IamUnitOfWork, PermissionGrant, PermissionGrantSet,
    ProjectId, RoleId, RoleKind, RoleName, RoleParts, ServiceName, SubjectRef, SystemComponent,
    UserRoleId, UserRoleParts,
};
use rstest::rstest;
use shared_domain::{Command as _, CommandHandler as _};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::role::FakeRoleRepository;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::user_role::FakeUserRoleRepository;

use super::{SeedServicePrincipalCommand, SeedServicePrincipalCommandHandler};
use crate::command::system_role::{PAGE, grants_of};
use crate::error::IamError;

const CHANGE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";
const ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";
const FRESH: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ae";
const STORED: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890b0";

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

fn users() -> ServiceName {
    ServiceName::new("users").unwrap()
}

fn command(role: AutomationRole) -> SeedServicePrincipalCommand {
    SeedServicePrincipalCommand {
        change_id: ChangeId::parse(CHANGE).unwrap(),
        role_id: RoleId::parse(ROLE).unwrap(),
        user_role_id: UserRoleId::parse(FRESH).unwrap(),
        principal: users(),
        role,
    }
}

fn declared(role: AutomationRole) -> PermissionGrantSet {
    grants_of(&role.grants(&users()).unwrap()).unwrap()
}

fn stored_role(name: &str, grants: PermissionGrantSet) -> RoleParts {
    RoleParts {
        id: RoleId::parse(ROLE).unwrap(),
        name: RoleName::new(name.to_owned()).unwrap(),
        description: None,
        kind: RoleKind::System,
        grants,
        version: EntityVersion::new(2).unwrap(),
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
        deleted_at: None,
    }
}

fn assignment() -> UserRoleParts {
    UserRoleParts {
        id: UserRoleId::parse(STORED).unwrap(),
        subject: SubjectRef::service(users()),
        role_id: RoleId::parse(ROLE).unwrap(),
        scope: AssignmentScope::Global,
        expires_at: None,
        version: EntityVersion::INITIAL,
        created_by: ActorRef::System(SystemComponent::Bootstrap),
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
        revoked_at: None,
    }
}

/// Runs the command over the stored roles and assignments and returns what it committed.
async fn seeded(
    role: AutomationRole,
    roles: Vec<RoleParts>,
    assignments: Vec<UserRoleParts>,
) -> Vec<IamChange> {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let port: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(&unit_of_work);
    SeedServicePrincipalCommandHandler::new(
        Arc::new(FakeRoleRepository::holding(roles)),
        Arc::new(FakeUserRoleRepository::holding(assignments)),
        port,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    )
    .handle(command(role))
    .await
    .unwrap();
    unit_of_work.committed()
}

fn types(change: &IamChange) -> Vec<&str> {
    change
        .parts()
        .events
        .iter()
        .map(|event| event.parts().event_type.as_str())
        .collect()
}

#[rstest]
#[case(
    AutomationRole::RouteRegistrar,
    "route-registrar-users",
    "Registers the routes and the upstream of one service."
)]
#[case(
    AutomationRole::PolicyDrill,
    "policy-drill",
    "Starts a policy resync and reads the policy status."
)]
#[tokio::test]
async fn a_new_principal_gets_its_system_role_with_exactly_the_declared_grants(
    #[case] role: AutomationRole,
    #[case] name: &str,
    #[case] description: &str,
) {
    let committed = seeded(role, Vec::new(), Vec::new()).await;

    assert_eq!(committed.len(), 1);
    let parts = committed[0].parts();
    assert_eq!(parts.change_id, command(role).change_id);
    let [
        ChangeStatement::SaveRole(saved),
        ChangeStatement::SaveUserRole(assigned),
    ] = parts.statements.as_slice()
    else {
        panic!("{:?}", parts.statements);
    };
    assert_eq!(saved.role().name.as_str(), name);
    assert_eq!(saved.role().kind, RoleKind::System);
    assert_eq!(saved.role().grants, declared(role));
    assert_eq!(
        saved
            .role()
            .description
            .as_ref()
            .map(|text| text.as_str().to_owned()),
        Some(description.to_owned())
    );
    assert_eq!(assigned.user_role().subject, SubjectRef::service(users()));
    assert_eq!(assigned.user_role().scope, AssignmentScope::Global);
    assert_eq!(assigned.user_role().expires_at, None);
    assert_eq!(
        parts.audit.parts().action.as_str(),
        "iam.bootstrap.principal"
    );
    assert_eq!(parts.audit.parts().actor.to_string(), "system:bootstrap");
    assert_eq!(
        types(&committed[0]),
        [
            "iam.role.created",
            "iam.role_permissions.changed",
            "iam.user_role.assigned",
            "iam.privileged_role.assigned",
        ]
    );
}

#[tokio::test]
async fn a_repeat_changes_nothing() {
    let role = AutomationRole::RouteRegistrar;

    let committed = seeded(
        role,
        vec![stored_role("route-registrar-users", declared(role))],
        vec![assignment()],
    )
    .await;

    assert_eq!(committed.len(), 0);
}

#[tokio::test]
async fn a_role_with_other_grants_is_set_back_to_the_declared_ones() {
    let role = AutomationRole::RouteRegistrar;
    let other = PermissionGrantSet::new([PermissionGrant::parse("rest:iam:*").unwrap()]).unwrap();

    let committed = seeded(
        role,
        vec![stored_role("route-registrar-users", other)],
        vec![assignment()],
    )
    .await;

    assert_eq!(committed.len(), 1);
    let parts = committed[0].parts();
    let [ChangeStatement::SaveRole(saved)] = parts.statements.as_slice() else {
        panic!("{:?}", parts.statements);
    };
    assert_eq!(saved.expected(), Some(EntityVersion::new(2).unwrap()));
    assert_eq!(saved.role().grants, declared(role));
    assert_eq!(parts.entity_version, EntityVersion::new(3).unwrap());
    assert_eq!(parts.effect, DecisionEffect::Affected);
    assert_eq!(parts.audit.parts().target.target_type(), "role");
    assert_eq!(parts.audit.parts().target.target_id(), ROLE);
    assert_eq!(parts.audit.parts().scope, None);
    assert_eq!(
        parts
            .audit
            .parts()
            .after
            .as_ref()
            .map(|after| after.as_str().to_owned()),
        Some(format!("role={ROLE} version=3"))
    );
    assert_eq!(
        types(&committed[0]),
        [
            "iam.role_permissions.changed",
            "iam.privileged_role.assigned"
        ]
    );
}

#[rstest]
#[case::none(Vec::new())]
#[case::other_subject(vec![UserRoleParts {
    subject: SubjectRef::service(ServiceName::new("notes").unwrap()),
    ..assignment()
}])]
#[case::project(vec![UserRoleParts {
    scope: AssignmentScope::Project(ProjectId::parse(STORED).unwrap()),
    ..assignment()
}])]
#[tokio::test]
async fn a_role_that_exists_is_assigned_when_the_principal_does_not_hold_it_globally(
    #[case] assignments: Vec<UserRoleParts>,
) {
    let role = AutomationRole::PolicyDrill;

    let committed = seeded(
        role,
        vec![stored_role("policy-drill", declared(role))],
        assignments,
    )
    .await;

    assert!(
        matches!(
            committed[0].parts().statements.as_slice(),
            [ChangeStatement::SaveUserRole(_)]
        ),
        "{committed:?}"
    );
}

#[rstest]
#[case::later(500_001, true)]
#[case::expired(499_999, false)]
#[tokio::test]
async fn an_assignment_with_an_expiry_becomes_permanent_in_place(
    #[case] hours: u64,
    #[case] declared_grants: bool,
) {
    let role = AutomationRole::PolicyDrill;
    let expiry = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(hours))
        .unwrap();
    let grants = if declared_grants {
        declared(role)
    } else {
        PermissionGrantSet::new([PermissionGrant::parse("rest:iam:*").unwrap()]).unwrap()
    };

    let committed = seeded(
        role,
        vec![stored_role("policy-drill", grants)],
        vec![UserRoleParts {
            expires_at: Some(AssignmentExpiry::restore(expiry)),
            ..assignment()
        }],
    )
    .await;

    assert_eq!(committed.len(), 1);
    let parts = committed[0].parts();
    let Some(ChangeStatement::SaveUserRole(saved)) = parts.statements.last() else {
        panic!("{:?}", parts.statements);
    };
    assert_eq!(parts.statements.len(), if declared_grants { 1 } else { 2 });
    assert_eq!(saved.expected(), Some(EntityVersion::INITIAL));
    assert_eq!(saved.user_role().id, assignment().id);
    assert_eq!(saved.user_role().expires_at, None);
    assert_eq!(saved.user_role().version, EntityVersion::new(2).unwrap());
    assert_eq!(parts.entity_version, EntityVersion::new(2).unwrap());
    assert_eq!(
        parts.audit.parts().target.target_id(),
        assignment().id.to_string()
    );
    assert_eq!(
        parts
            .audit
            .parts()
            .after
            .as_ref()
            .map(|after| after.as_str().to_owned()),
        Some(format!(
            "subject=service:users role={ROLE} roleVersion={} scope=global expiresAt=none version=2",
            if declared_grants { 2 } else { 3 }
        ))
    );
    let before = parts.audit.parts().before.as_ref().unwrap();
    assert_eq!(
        before.as_str(),
        format!(
            "expiresAt={} version=1",
            humantime::format_rfc3339_micros(expiry)
        )
    );
    let alerts = types(&committed[0])
        .into_iter()
        .filter(|name| *name == "iam.privileged_role.assigned")
        .count();
    assert_eq!(alerts, 1);
    assert!(
        types(&committed[0]).ends_with(&["iam.user_role.updated", "iam.privileged_role.assigned"]),
        "{:?}",
        types(&committed[0])
    );
}

#[tokio::test]
async fn the_role_is_found_after_a_full_page_of_longer_names() {
    let role = AutomationRole::PolicyDrill;
    let mut roles: Vec<RoleParts> = (1..=u128::from(PAGE))
        .map(|number| RoleParts {
            id: RoleId::parse(&format!("00000000-0000-7000-8000-{number:012x}")).unwrap(),
            ..stored_role(&format!("policy-drill-{number}"), declared(role))
        })
        .collect();
    roles.push(stored_role("policy-drill", declared(role)));

    let committed = seeded(role, roles, vec![assignment()]).await;

    assert_eq!(committed.len(), 0);
}

#[tokio::test]
async fn a_principal_that_cannot_hold_the_role_commits_nothing() {
    let unit_of_work = Arc::new(FakeIamUnitOfWork::new());
    let port: Arc<dyn IamUnitOfWork> = Arc::<FakeIamUnitOfWork>::clone(&unit_of_work);
    let handler = SeedServicePrincipalCommandHandler::new(
        Arc::new(FakeRoleRepository::new()),
        Arc::new(FakeUserRoleRepository::new()),
        port,
        Arc::new(FixedClock::at(at())),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );

    let error = handler
        .handle(SeedServicePrincipalCommand {
            principal: ServiceName::new("anonymous").unwrap(),
            ..command(AutomationRole::RouteRegistrar)
        })
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Internal(_)), "{error:?}");
    assert_eq!(unit_of_work.committed().len(), 0);
}

#[test]
fn the_command_is_named_after_its_type() {
    assert_eq!(
        SeedServicePrincipalCommand::NAME,
        "SeedServicePrincipalCommand"
    );
}
