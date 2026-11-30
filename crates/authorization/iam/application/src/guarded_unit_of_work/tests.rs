use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use iam_domain::IamUnitOfWork as _;
use iam_domain::{
    ActorRef, AssignmentAttempt, AssignmentScope, AuditOutcome, ChangeStatement, CompiledRoleSet,
    DecisionBasis, DecisionEffect, EntityVersion, GraphQlPermission, GuardCheck, IamChange,
    LockGuard, PermissionFlags, PermissionGrant, PermissionGrantSet, PermissionId, PermissionKey,
    ProjectId, RepositoryError, RestPermission, RoleAssignment, RoleBasis, RoleId, RoleKind,
    RoleParts, SecurityAuditEvent, ServiceName, StartupLock, SubjectPolicy, SubjectRef,
    SystemComponent, UserRoleId, UserRoleParts, WriteMode,
};
use iam_domain::{PlatformAdministrator, PolicyReadRepository, ServiceCatalog};
use shared_domain::Uuid;
use test_support::clock::FixedClock;
use test_support::graphql_permission::FakeGraphQlPermissionRepository;
use test_support::policy_epoch::{policy_epoch, seeded_policy_epoch};
use test_support::policy_read::FakePolicyReadRepository;
use test_support::rest_permission::FakeRestPermissionRepository;
use test_support::role::{FakeRoleRepository, role};
use test_support::seed::TestRng;
use test_support::startup_lock::FakeStartupLock;
use test_support::unit_of_work::{FakeIamUnitOfWork, audit_parts, iam_change, rebuilt};
use test_support::user_role::FakeUserRoleRepository;

use super::{GuardReads, GuardedUnitOfWork};
use crate::administrator_safeguard::{AdministratorSafeguard, SafeguardPorts};
use crate::rejected_attempt_fixtures::FakeRejectedAttemptLog;

const ACTOR: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const SUBJECT: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ac";
const GRANTOR_ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-000000000a01";
const PAYER_ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-000000000a02";
const ADMIN_ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-000000000a03";
const FIRST_ADMIN: &str = "0190f2a8-7b3c-7d4e-8f10-000000000c01";
const SECOND_ADMIN: &str = "0190f2a8-7b3c-7d4e-8f10-000000000c02";
const PROJECT: &str = "0190f2a8-7b3c-7d4e-8f10-000000000b01";

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

fn actor() -> SubjectRef {
    SubjectRef::user(Uuid::parse(ACTOR).unwrap())
}

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn grant(text: &str) -> PermissionGrant {
    PermissionGrant::parse(text).unwrap()
}

/// The policy of an actor that holds `grants` through one assignment in `scope`.
fn policy_of(grants: &[&str], scope: AssignmentScope) -> SubjectPolicy {
    let role_id = RoleId::parse(GRANTOR_ROLE).unwrap();
    let set = CompiledRoleSet::from_active(
        &PermissionGrantSet::new(grants.iter().map(|text| grant(text))).unwrap(),
    );
    SubjectPolicy::new(
        seeded_policy_epoch(),
        vec![RoleAssignment::new(role_id, scope, None)],
        BTreeMap::from([(role_id, set)]),
    )
}

/// The stores that the unit of work reads, and what it wrote.
struct World {
    unit: GuardedUnitOfWork,
    committed: Arc<FakeIamUnitOfWork>,
    attempts: Arc<FakeRejectedAttemptLog>,
}

/// The unit of work over `inner` with a safeguard of the last administrator that reads the roles
/// and the assignments given.
fn unit_over(
    inner: Arc<FakeIamUnitOfWork>,
    reads: GuardReads,
    (roles, assignments): (Arc<FakeRoleRepository>, Vec<UserRoleParts>),
    clock: SystemTime,
) -> GuardedUnitOfWork {
    unit_locking(
        inner,
        reads,
        (roles, assignments),
        clock,
        Arc::new(FakeStartupLock::new()),
    )
}

/// [`unit_over`] whose safeguard takes its lock from `startup_lock`.
fn unit_locking(
    inner: Arc<FakeIamUnitOfWork>,
    reads: GuardReads,
    (roles, assignments): (Arc<FakeRoleRepository>, Vec<UserRoleParts>),
    clock: SystemTime,
    startup_lock: Arc<dyn StartupLock>,
) -> GuardedUnitOfWork {
    let safeguard = AdministratorSafeguard::new(
        SafeguardPorts {
            roles,
            user_roles: Arc::new(FakeUserRoleRepository::holding(assignments)),
            rejected_attempts: Arc::clone(&reads.rejected_attempts),
            startup_lock,
        },
        Arc::new(FixedClock::at(clock)),
    );
    GuardedUnitOfWork::new(
        inner,
        reads,
        Arc::new(safeguard),
        Arc::new(FixedClock::at(clock)),
    )
}

/// What the stores hold before the unit of work runs.
struct Setup {
    policy: Option<SubjectPolicy>,
    roles: Vec<RoleParts>,
    sensitive: Vec<&'static str>,
    sensitive_graphql: Vec<&'static str>,
    assignments: Vec<UserRoleParts>,
    clock: SystemTime,
    startup_lock: Arc<dyn StartupLock>,
}

impl Setup {
    /// An actor that holds `grants` at global scope.
    fn holding(grants: &[&str]) -> Self {
        Self::with_policy(policy_of(grants, AssignmentScope::Global))
    }

    fn with_policy(policy: SubjectPolicy) -> Self {
        Self {
            policy: Some(policy),
            roles: Vec::new(),
            sensitive: Vec::new(),
            sensitive_graphql: Vec::new(),
            assignments: Vec::new(),
            clock: now(),
            startup_lock: Arc::new(FakeStartupLock::new()),
        }
    }

    /// A role named Payer with the grants.
    fn with_payer_role(mut self, grants: &[&str]) -> Self {
        let mut parts = role(&mut TestRng::from_seed(7), "Payer", RoleKind::Custom)
            .parts()
            .clone();
        parts.id = RoleId::parse(PAYER_ROLE).unwrap();
        parts.grants = PermissionGrantSet::new(grants.iter().map(|text| grant(text))).unwrap();
        self.roles.push(parts);
        self
    }

    fn with_sensitive_rest_key(mut self, key: &'static str) -> Self {
        self.sensitive.push(key);
        self
    }

    fn with_sensitive_graphql_key(mut self, key: &'static str) -> Self {
        self.sensitive_graphql.push(key);
        self
    }

    /// The platform administrator role with `grants`, and its `assignments`.
    fn with_administrators(mut self, grants: &[&str], assignments: Vec<UserRoleParts>) -> Self {
        let mut parts = role(
            &mut TestRng::from_seed(9),
            "iam-platform-admin",
            RoleKind::System,
        )
        .parts()
        .clone();
        parts.id = RoleId::parse(ADMIN_ROLE).unwrap();
        parts.grants = PermissionGrantSet::new(grants.iter().map(|text| grant(text))).unwrap();
        self.roles.push(parts);
        self.assignments = assignments;
        self
    }

    fn build(self) -> World {
        let rest = FakeRestPermissionRepository::new();
        for (index, key) in self.sensitive.iter().enumerate() {
            let entry = RestPermission::create(
                PermissionId::parse(&format!("0190f2a8-7b3c-7d4e-8f10-0000000001{index:02}"))
                    .unwrap(),
                PermissionKey::parse(key).unwrap(),
                PermissionFlags::NONE.with_sensitive(),
            )
            .unwrap();
            rest.insert(&entry).unwrap();
        }
        let graphql = FakeGraphQlPermissionRepository::new();
        for (index, key) in self.sensitive_graphql.iter().enumerate() {
            let entry = GraphQlPermission::create(
                PermissionId::parse(&format!("0190f2a8-7b3c-7d4e-8f10-0000000002{index:02}"))
                    .unwrap(),
                PermissionKey::parse(key).unwrap(),
                PermissionFlags::NONE.with_sensitive(),
            )
            .unwrap();
            graphql.insert(&entry).unwrap();
        }
        let policy = self
            .policy
            .map_or_else(FakePolicyReadRepository::failing, |policy| {
                FakePolicyReadRepository::new().with_subject(actor(), policy)
            });
        let committed = Arc::new(FakeIamUnitOfWork::new());
        let attempts = Arc::new(FakeRejectedAttemptLog::new());
        let roles = Arc::new(FakeRoleRepository::holding(self.roles));
        let unit = unit_locking(
            Arc::<FakeIamUnitOfWork>::clone(&committed),
            GuardReads {
                policy: Arc::new(policy),
                roles: Arc::<FakeRoleRepository>::clone(&roles),
                rest_permissions: Arc::new(rest),
                graphql_permissions: Arc::new(graphql),
                rejected_attempts: Arc::<FakeRejectedAttemptLog>::clone(&attempts),
            },
            (roles, self.assignments),
            self.clock,
            self.startup_lock,
        );
        World {
            unit,
            committed,
            attempts,
        }
    }
}

/// A change by `actor` that asks for `check`, or for none.
fn change_by(actor: ActorRef, check: Option<GuardCheck>) -> IamChange {
    let base = iam_change(&mut TestRng::from_seed(3), DecisionEffect::Affected, 0);
    let mut parts = audit_parts(&base);
    parts.actor = actor;
    parts.scope = None;
    parts.outcome = AuditOutcome::Committed;
    parts.reason = None;
    let audit = SecurityAuditEvent::record(parts).unwrap();
    let change = rebuilt(&base, |change| change.audit = audit);
    match check {
        Some(check) => change.with_guard(check),
        None => change,
    }
}

fn user_change(check: GuardCheck) -> IamChange {
    change_by(ActorRef::User(Uuid::parse(ACTOR).unwrap()), Some(check))
}

fn grants(texts: &[&str]) -> GuardCheck {
    GuardCheck::Grants {
        role_id: RoleId::parse(PAYER_ROLE).unwrap(),
        grants: texts.iter().map(|text| grant(text)).collect(),
    }
}

fn assignment(subject: &str) -> GuardCheck {
    GuardCheck::Assignment {
        subject: SubjectRef::user(Uuid::parse(subject).unwrap()),
        role_id: RoleId::parse(PAYER_ROLE).unwrap(),
    }
}

fn role_deletion(subjects: &[&str]) -> GuardCheck {
    GuardCheck::RoleDeletion {
        role_id: RoleId::parse(PAYER_ROLE).unwrap(),
        subjects: subjects
            .iter()
            .map(|subject| SubjectRef::user(Uuid::parse(subject).unwrap()))
            .collect(),
    }
}

fn spec(name: &str, flag_downgrade: bool) -> GuardCheck {
    GuardCheck::Spec {
        service: service(name),
        flag_downgrade,
    }
}

fn route_scope(names: &[&str]) -> GuardCheck {
    GuardCheck::RouteScope {
        services: names.iter().map(|name| service(name)).collect(),
    }
}

fn route(names: &[&str], anonymous_key: bool) -> GuardCheck {
    GuardCheck::Route {
        services: names.iter().map(|name| service(name)).collect(),
        anonymous_key,
    }
}

fn upstream(names: &[&str], credentials_key: bool) -> GuardCheck {
    GuardCheck::Upstream {
        services: names.iter().map(|name| service(name)).collect(),
        credentials_key,
    }
}

async fn commit(world: &World, change: IamChange) -> Result<(), RepositoryError> {
    world
        .unit
        .commit(change, WriteMode::Published)
        .await
        .map(|_receipt| ())
}

fn assert_refused(world: &World, result: &Result<(), RepositoryError>, reason: &str) {
    assert!(
        matches!(result, Err(RepositoryError::Forbidden)),
        "{result:?}"
    );
    assert_eq!(world.committed.committed(), Vec::<IamChange>::new());
    let offered = world.attempts.offered();
    let [attempt] = offered.as_slice() else {
        panic!("one rejected attempt expected: {offered:?}");
    };
    assert_eq!(attempt.reason.as_str(), reason);
    assert_eq!(attempt.actor, ActorRef::User(Uuid::parse(ACTOR).unwrap()));
    assert_eq!(attempt.occurred_at, now());
}

#[tokio::test]
async fn a_change_that_asks_for_no_check_commits_unchanged() {
    let world = Setup::holding(&[]).build();
    let change = change_by(ActorRef::User(Uuid::parse(ACTOR).unwrap()), None);

    commit(&world, change.clone()).await.unwrap();

    assert_eq!(world.committed.committed(), vec![change]);
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn an_iam_component_acts_without_a_check() {
    let world = Setup::holding(&[]).build();
    let change = change_by(
        ActorRef::System(SystemComponent::Startup),
        Some(spec("iam", false)),
    );

    commit(&world, change).await.unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_grant_by_an_actor_that_holds_the_key_of_the_service_commits_with_the_decided_basis() {
    let world = Setup::holding(&["iam:grant:core"]).build();

    commit(&world, user_change(grants(&["rest:core:GET /users"])))
        .await
        .unwrap();

    let committed = world.committed.committed();
    let [change] = committed.as_slice() else {
        panic!("one change expected");
    };
    assert_eq!(
        change.parts().statements,
        vec![ChangeStatement::ExpectDecisionBasis(Box::new(
            DecisionBasis::new(
                actor(),
                policy_of(&["iam:grant:core"], AssignmentScope::Global)
            )
            .with_role(RoleBasis {
                role_id: RoleId::parse(PAYER_ROLE).unwrap(),
                version: None,
            })
        ))]
    );
    assert_eq!(world.attempts.offered(), Vec::new());
}

/// A change of the grants of the role `role_id`, as the actor.
fn grants_of(role_id: &str, texts: &[&str]) -> GuardCheck {
    GuardCheck::Grants {
        role_id: RoleId::parse(role_id).unwrap(),
        grants: texts.iter().map(|text| grant(text)).collect(),
    }
}

#[tokio::test]
async fn an_actor_cannot_add_a_reserved_key_to_a_role_it_holds() {
    let world = Setup::holding(&["iam:grant:iam"]).build();

    let result = commit(
        &world,
        user_change(grants_of(
            GRANTOR_ROLE,
            &["iam:grant:*", "iam:revoke:global"],
        )),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn an_actor_cannot_remove_a_key_from_a_role_it_holds() {
    let world = Setup::holding(&["iam:grant:iam"]).build();

    let result = commit(
        &world,
        user_change(grants_of(GRANTOR_ROLE, &["iam:grant:iam"])),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn an_expired_assignment_of_the_edited_role_does_not_block_the_edit() {
    let held = RoleId::parse(GRANTOR_ROLE).unwrap();
    let payer = RoleId::parse(PAYER_ROLE).unwrap();
    let set =
        CompiledRoleSet::from_active(&PermissionGrantSet::new([grant("iam:grant:core")]).unwrap());
    let expired = now().checked_sub(Duration::from_secs(1));
    let policy = SubjectPolicy::new(
        seeded_policy_epoch(),
        vec![
            RoleAssignment::new(held, AssignmentScope::Global, None),
            RoleAssignment::new(payer, AssignmentScope::Global, expired),
        ],
        BTreeMap::from([(held, set)]),
    );
    let world = Setup::with_policy(policy).build();

    commit(&world, user_change(grants(&["rest:core:GET /users"])))
        .await
        .unwrap();

    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn an_edit_of_a_role_the_actor_does_not_hold_records_the_role_in_the_basis() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_payer_role(&[])
        .build();

    commit(&world, user_change(grants(&["rest:core:GET /users"])))
        .await
        .unwrap();

    let committed = world.committed.committed();
    let Some(ChangeStatement::ExpectDecisionBasis(basis)) = committed[0].parts().statements.last()
    else {
        panic!("a decision basis expected");
    };
    assert_eq!(basis.roles().len(), 1);
    assert_eq!(basis.roles()[0].role_id, RoleId::parse(PAYER_ROLE).unwrap());
    assert!(basis.roles()[0].version.is_some());
}

#[tokio::test]
async fn an_assignment_commits_with_the_version_of_the_role_whose_grants_it_read() {
    let world = Setup::holding(&["iam:grant:payment"])
        .with_payer_role(&["rest:payment:POST /charges"])
        .build();
    let payer = RoleId::parse(PAYER_ROLE).unwrap();
    let version = role(&mut TestRng::from_seed(7), "Payer", RoleKind::Custom)
        .parts()
        .version;

    commit(&world, user_change(assignment(SUBJECT)))
        .await
        .unwrap();

    let committed = world.committed.committed();
    let [change] = committed.as_slice() else {
        panic!("one change expected");
    };
    let expected = DecisionBasis::new(
        actor(),
        policy_of(&["iam:grant:payment"], AssignmentScope::Global),
    )
    .with_role(RoleBasis {
        role_id: payer,
        version: Some(version),
    });
    assert_eq!(
        change.parts().statements,
        vec![ChangeStatement::ExpectDecisionBasis(Box::new(expected))]
    );
}

#[tokio::test]
async fn an_assignment_of_an_unknown_role_commits_expecting_the_role_to_stay_unknown() {
    let world = Setup::holding(&[]).build();

    commit(&world, user_change(assignment(SUBJECT)))
        .await
        .unwrap();

    let committed = world.committed.committed();
    let [change] = committed.as_slice() else {
        panic!("one change expected");
    };
    let Some(ChangeStatement::ExpectDecisionBasis(basis)) = change.parts().statements.last() else {
        panic!("a decision basis expected: {change:?}");
    };
    assert_eq!(
        basis.roles(),
        &[RoleBasis {
            role_id: RoleId::parse(PAYER_ROLE).unwrap(),
            version: None,
        }]
    );
}

#[tokio::test]
async fn a_grant_key_held_only_at_project_scope_is_refused_and_audited() {
    let project = ProjectId::parse(PROJECT).unwrap();
    let world = Setup::with_policy(policy_of(
        &["iam:grant:core"],
        AssignmentScope::Project(project),
    ))
    .build();

    let result = commit(&world, user_change(grants(&["rest:core:GET /users"]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_sensitive_key_without_the_sensitive_grant_key_is_refused() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_sensitive_rest_key("rest:core:POST /users/{}/ban")
        .build();

    let result = commit(
        &world,
        user_change(grants(&["rest:core:POST /users/{}/ban"])),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_sensitive_graphql_key_without_the_sensitive_grant_key_is_refused() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_sensitive_graphql_key("gql:core:Mutation.banUser")
        .build();

    let result = commit(
        &world,
        user_change(grants(&[
            "gql:core:Mutation.banUser",
            "gql:core:Query.users",
        ])),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_sensitive_graphql_key_with_the_sensitive_grant_key_commits() {
    let world = Setup::holding(&["iam:grant:core", "iam:grant:sensitive"])
        .with_sensitive_graphql_key("gql:core:Mutation.banUser")
        .build();

    commit(&world, user_change(grants(&["gql:core:Mutation.banUser"])))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_reserved_key_among_the_grants_is_checked_without_a_catalogue_read() {
    let world = Setup::holding(&["iam:grant:core"]).build();

    let result = commit(&world, user_change(grants(&["iam:grant:core"]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_reserved_key_the_actor_lacks_is_refused_to_a_holder_of_the_iam_grant_key() {
    let world = Setup::holding(&["iam:grant:iam", "iam:route:anonymous"]).build();

    let result = commit(
        &world,
        user_change(grants(&["iam:route:anonymous", "iam:upstream:credentials"])),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_reserved_key_the_actor_holds_with_the_iam_grant_key_commits() {
    let world = Setup::holding(&["iam:grant:iam", "iam:upstream:credentials"]).build();

    commit(&world, user_change(grants(&["iam:upstream:credentials"])))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn a_reserved_route_key_of_a_service_is_covered_by_the_global_route_key() {
    let world = Setup::holding(&["iam:grant:iam", "iam:route:*"]).build();

    commit(&world, user_change(grants(&["iam:route:core"])))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn removing_a_reserved_key_the_actor_lacks_is_refused() {
    let world = Setup::holding(&["iam:grant:iam"])
        .with_payer_role(&["iam:audit:read"])
        .build();

    let result = commit(&world, user_change(grants(&["iam:audit:read"]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn assigning_a_role_that_grants_a_reserved_key_the_actor_lacks_is_refused() {
    let world = Setup::holding(&["iam:grant:*", "iam:grant:sensitive", "iam:grant:wildcard"])
        .with_payer_role(&["rest:iam:POST /api/upstreams", "iam:upstream:credentials"])
        .build();

    let result = commit(&world, user_change(assignment(SUBJECT))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn assigning_a_role_that_grants_a_reserved_key_the_actor_holds_commits() {
    let world = Setup::holding(&["iam:grant:*", "iam:upstream:credentials"])
        .with_payer_role(&["rest:iam:POST /api/upstreams", "iam:upstream:credentials"])
        .build();

    commit(&world, user_change(assignment(SUBJECT)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn revoking_or_changing_an_assignment_of_a_role_with_a_reserved_key_the_actor_lacks_is_refused()
 {
    for attempt in [AssignmentAttempt::Revoke, AssignmentAttempt::Expire(None)] {
        let world = Setup::holding(&["iam:grant:*"])
            .with_administrators(
                &["iam:audit:read"],
                vec![
                    admin_assignment(FIRST_ADMIN),
                    admin_assignment(SECOND_ADMIN),
                ],
            )
            .build();

        let result = commit(&world, administrator_change(FIRST_ADMIN, attempt)).await;

        assert_refused(&world, &result, "escalation.denied");
    }
}

#[tokio::test]
async fn deleting_a_role_that_grants_a_reserved_key_the_actor_lacks_is_refused() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_payer_role(&["iam:revoke:global"])
        .build();

    let result = commit(&world, user_change(role_deletion(&[SUBJECT]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn the_bulk_deletion_check_of_a_role_with_a_reserved_key_the_actor_lacks_refuses() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_payer_role(&["iam:policy:resync"])
        .build();

    let result = world
        .unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)])
        .await;

    assert!(
        matches!(result, Err(RepositoryError::Forbidden)),
        "{result:?}"
    );
    assert_eq!(
        world.attempts.offered()[0].reason.as_str(),
        "escalation.denied"
    );
}

#[tokio::test]
async fn the_platform_administrator_assigns_a_role_with_every_reserved_key() {
    let world = Setup::holding(&PlatformAdministrator::GRANTS)
        .with_payer_role(&PlatformAdministrator::GRANTS)
        .build();

    commit(&world, user_change(assignment(SUBJECT)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_sensitive_key_with_the_sensitive_grant_key_commits() {
    let world = Setup::holding(&["iam:grant:core", "iam:grant:sensitive"])
        .with_sensitive_rest_key("rest:core:POST /users/{}/ban")
        .build();

    commit(
        &world,
        user_change(grants(&["rest:core:POST /users/{}/ban"])),
    )
    .await
    .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_wildcard_without_the_wildcard_grant_key_is_refused() {
    let world = Setup::holding(&["iam:grant:*"]).build();

    let result = commit(&world, user_change(grants(&["rest:core:*"]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn assigning_a_role_that_grants_another_service_is_refused() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = commit(&world, user_change(assignment(SUBJECT))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn deleting_a_role_that_grants_another_service_is_refused() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = commit(&world, user_change(role_deletion(&[SUBJECT]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn deleting_a_role_revokes_no_assignment_of_the_actor_itself() {
    let world = Setup::holding(&["iam:grant:payment"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = commit(&world, user_change(role_deletion(&[SUBJECT, ACTOR]))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn deleting_a_role_whose_keys_the_actor_may_grant_commits() {
    let world = Setup::holding(&["iam:grant:payment"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    commit(&world, user_change(role_deletion(&[SUBJECT])))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn assigning_a_role_whose_keys_the_actor_may_grant_commits() {
    let world = Setup::holding(&["iam:grant:payment"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    commit(&world, user_change(assignment(SUBJECT)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn an_assignment_whose_subject_is_the_actor_is_refused_whatever_it_holds() {
    let world = Setup::holding(&["iam:grant:*", "iam:grant:sensitive", "iam:grant:wildcard"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = commit(&world, user_change(assignment(ACTOR))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_service_principal_cannot_assign_a_role_to_itself() {
    let principal = service("pipeline");
    let policy = FakePolicyReadRepository::new().with_subject(
        SubjectRef::service(principal.clone()),
        policy_of(&["iam:grant:*"], AssignmentScope::Global),
    );
    let committed = Arc::new(FakeIamUnitOfWork::new());
    let attempts = Arc::new(FakeRejectedAttemptLog::new());
    let roles = Arc::new(FakeRoleRepository::new());
    let unit = unit_over(
        Arc::<FakeIamUnitOfWork>::clone(&committed),
        GuardReads {
            policy: Arc::new(policy),
            roles: Arc::<FakeRoleRepository>::clone(&roles),
            rest_permissions: Arc::new(FakeRestPermissionRepository::new()),
            graphql_permissions: Arc::new(FakeGraphQlPermissionRepository::new()),
            rejected_attempts: Arc::<FakeRejectedAttemptLog>::clone(&attempts),
        },
        (roles, Vec::new()),
        now(),
    );
    let check = GuardCheck::Assignment {
        subject: SubjectRef::service(principal.clone()),
        role_id: RoleId::parse(PAYER_ROLE).unwrap(),
    };

    let result = unit
        .commit(
            change_by(ActorRef::Service(principal), Some(check)),
            WriteMode::Published,
        )
        .await;

    assert!(matches!(result, Err(RepositoryError::Forbidden)));
    assert_eq!(committed.committed(), Vec::<IamChange>::new());
    assert_eq!(attempts.offered().len(), 1);
}

#[tokio::test]
async fn a_pipeline_with_the_spec_key_of_a_service_stores_its_version_and_no_other() {
    let world = Setup::holding(&["iam:spec:core"]).build();

    commit(&world, user_change(spec("core", false)))
        .await
        .unwrap();
    let refused = commit(&world, user_change(spec("payment", false))).await;

    assert!(matches!(refused, Err(RepositoryError::Forbidden)));
    assert_eq!(world.committed.committed().len(), 1);
    let offered = world.attempts.offered();
    let [attempt] = offered.as_slice() else {
        panic!("one rejected attempt expected: {offered:?}");
    };
    assert_eq!(attempt.reason.as_str(), "spec_scope.denied");
}

#[tokio::test]
async fn the_global_spec_key_never_covers_the_iam_service() {
    let world = Setup::holding(&["iam:spec:*"]).build();

    let result = commit(&world, user_change(spec("iam", false))).await;

    assert_refused(&world, &result, "spec_scope.denied");
}

#[tokio::test]
async fn the_iam_spec_key_covers_the_iam_service() {
    let world = Setup::holding(&["iam:spec:iam"]).build();

    commit(&world, user_change(spec("iam", false)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_confirmed_flag_downgrade_without_the_sensitive_grant_key_is_refused() {
    let world = Setup::holding(&["iam:spec:core"]).build();

    let result = commit(&world, user_change(spec("core", true))).await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn a_flag_downgrade_without_either_key_is_refused_for_the_spec_key() {
    let world = Setup::holding(&[]).build();

    let result = commit(&world, user_change(spec("core", true))).await;

    assert_refused(&world, &result, "spec_scope.denied");
}

#[tokio::test]
async fn a_confirmed_flag_downgrade_with_the_sensitive_grant_key_commits() {
    let world = Setup::holding(&["iam:spec:core", "iam:grant:sensitive"]).build();

    commit(&world, user_change(spec("core", true)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_policy_that_cannot_be_read_fails_the_change_without_a_refusal_record() {
    let mut setup = Setup::holding(&[]);
    setup.policy = None;
    let world = setup.build();

    let result = commit(&world, user_change(spec("core", false))).await;

    assert!(matches!(result, Err(RepositoryError::Unavailable(_))));
    assert_eq!(world.committed.committed(), Vec::<IamChange>::new());
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn a_change_of_an_entry_of_a_service_needs_the_route_key_of_each_of_its_services() {
    let world = Setup::holding(&["iam:route:core"]).build();

    commit(&world, user_change(route_scope(&["core"])))
        .await
        .unwrap();
    let refused = commit(&world, user_change(route_scope(&["core", "payment"]))).await;

    assert!(matches!(refused, Err(RepositoryError::Forbidden)));
    assert_eq!(world.committed.committed().len(), 1);
    let offered = world.attempts.offered();
    let [attempt] = offered.as_slice() else {
        panic!("one rejected attempt expected: {offered:?}");
    };
    assert_eq!(attempt.reason.as_str(), "route_scope.denied");
}

#[tokio::test]
async fn the_global_route_key_covers_every_service_but_iam() {
    let world = Setup::holding(&["iam:route:*"]).build();

    commit(&world, user_change(route_scope(&["core", "payment"])))
        .await
        .unwrap();
    let result = commit(&world, user_change(route_scope(&["iam"]))).await;

    assert!(matches!(result, Err(RepositoryError::Forbidden)));
    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_change_of_an_entry_without_the_route_key_is_refused_and_audited() {
    let world = Setup::holding(&["iam:spec:*"]).build();

    let result = commit(&world, user_change(route_scope(&["core"]))).await;

    assert_refused(&world, &result, "route_scope.denied");
}

#[tokio::test]
async fn a_route_change_that_needs_no_anonymous_key_is_decided_by_the_route_keys_alone() {
    let world = Setup::holding(&["iam:route:core"]).build();

    commit(&world, user_change(route(&["core"], false)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn a_route_change_in_a_service_without_the_key_is_refused_before_the_anonymous_key() {
    let world = Setup::holding(&["iam:route:core"]).build();

    let result = commit(&world, user_change(route(&["core", "payment"], true))).await;

    assert_refused(&world, &result, "route_scope.denied");
}

#[tokio::test]
async fn a_route_change_that_needs_the_anonymous_key_is_refused_without_it_and_audited() {
    let world = Setup::holding(&["iam:route:core"]).build();

    let result = commit(&world, user_change(route(&["core"], true))).await;

    assert_refused(&world, &result, "anonymous_route_forbidden");
}

#[tokio::test]
async fn a_holder_of_the_anonymous_key_commits_the_route_change() {
    let world = Setup::holding(&["iam:route:core", "iam:route:anonymous"]).build();

    commit(&world, user_change(route(&["core"], true)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn an_upstream_change_that_needs_no_credentials_key_is_decided_by_the_route_keys_alone() {
    let world = Setup::holding(&["iam:route:core"]).build();

    commit(&world, user_change(upstream(&["core"], false)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

#[tokio::test]
async fn an_upstream_change_in_a_service_without_the_key_is_refused_before_the_credentials_key() {
    let world = Setup::holding(&["iam:route:core"]).build();

    let result = commit(&world, user_change(upstream(&["core", "payment"], true))).await;

    assert_refused(&world, &result, "route_scope.denied");
}

#[tokio::test]
async fn an_upstream_change_that_needs_the_credentials_key_is_refused_without_it_and_audited() {
    let world = Setup::holding(&["iam:route:core", "iam:route:anonymous"]).build();

    let result = commit(&world, user_change(upstream(&["core"], true))).await;

    assert_refused(&world, &result, "forward_credentials_forbidden");
}

#[tokio::test]
async fn a_holder_of_the_credentials_key_commits_the_upstream_change() {
    let world = Setup::holding(&["iam:route:core", "iam:upstream:credentials"]).build();

    commit(&world, user_change(upstream(&["core"], true)))
        .await
        .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
}

/// The global assignment `id` of the administrator role to the user `id`.
fn admin_assignment(id: &str) -> UserRoleParts {
    UserRoleParts {
        id: UserRoleId::parse(id).unwrap(),
        subject: SubjectRef::user(Uuid::parse(id).unwrap()),
        role_id: RoleId::parse(ADMIN_ROLE).unwrap(),
        scope: AssignmentScope::Global,
        expires_at: None,
        version: EntityVersion::INITIAL,
        created_by: ActorRef::User(Uuid::parse(ACTOR).unwrap()),
        created_at: SystemTime::UNIX_EPOCH,
        updated_at: SystemTime::UNIX_EPOCH,
        revoked_at: None,
    }
}

fn administrator_change(id: &str, attempt: AssignmentAttempt) -> IamChange {
    user_change(GuardCheck::AdministratorAssignment {
        held: Box::new(admin_assignment(id)),
        attempt,
    })
}

#[tokio::test]
async fn the_rights_check_of_an_assignment_comes_before_the_last_administrator_safeguard() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_administrators(
            &["rest:payment:GET /invoices"],
            vec![admin_assignment(FIRST_ADMIN)],
        )
        .build();

    let result = commit(
        &world,
        administrator_change(FIRST_ADMIN, AssignmentAttempt::Revoke),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn the_last_administrator_is_refused_as_such_to_an_actor_with_the_grant_keys() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_administrators(&[], vec![admin_assignment(FIRST_ADMIN)])
        .build();

    let result = commit(
        &world,
        administrator_change(FIRST_ADMIN, AssignmentAttempt::Revoke),
    )
    .await;

    assert!(
        matches!(result, Err(RepositoryError::LastAdministrator)),
        "{result:?}"
    );
    assert_eq!(world.committed.committed(), Vec::<IamChange>::new());
    let offered = world.attempts.offered();
    let [attempt] = offered.as_slice() else {
        panic!("one rejected attempt expected: {offered:?}");
    };
    assert_eq!(attempt.reason.as_str(), "last_administrator");
    assert_eq!(attempt.action.as_str(), "user_role.revoke");
}

#[tokio::test]
async fn an_earlier_expiry_of_the_last_administrator_is_refused_by_the_safeguard() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_administrators(&[], vec![admin_assignment(FIRST_ADMIN)])
        .build();
    let sooner = now().checked_add(Duration::from_hours(1)).unwrap();

    let result = commit(
        &world,
        administrator_change(FIRST_ADMIN, AssignmentAttempt::Expire(Some(sooner))),
    )
    .await;

    assert!(
        matches!(result, Err(RepositoryError::LastAdministrator)),
        "{result:?}"
    );
    assert_eq!(
        world.attempts.offered()[0].action.as_str(),
        "user_role.update"
    );
}

#[tokio::test]
async fn an_administrator_is_revoked_while_another_one_is_active() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_administrators(
            &[],
            vec![
                admin_assignment(FIRST_ADMIN),
                admin_assignment(SECOND_ADMIN),
            ],
        )
        .build();

    commit(
        &world,
        administrator_change(FIRST_ADMIN, AssignmentAttempt::Revoke),
    )
    .await
    .unwrap();

    assert_eq!(world.committed.committed().len(), 1);
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn an_iam_component_is_held_to_the_safeguard_of_the_last_administrator() {
    let world = Setup::holding(&[])
        .with_administrators(&[], vec![admin_assignment(FIRST_ADMIN)])
        .build();
    let change = change_by(
        ActorRef::System(SystemComponent::Startup),
        Some(GuardCheck::AdministratorAssignment {
            held: Box::new(admin_assignment(FIRST_ADMIN)),
            attempt: AssignmentAttempt::Revoke,
        }),
    );

    let result = commit(&world, change).await;

    assert!(
        matches!(result, Err(RepositoryError::LastAdministrator)),
        "{result:?}"
    );
    assert_eq!(world.committed.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn an_assignment_of_the_actor_is_refused_before_the_safeguard() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_administrators(&[], vec![admin_assignment(ACTOR)])
        .build();

    let result = commit(
        &world,
        administrator_change(ACTOR, AssignmentAttempt::Revoke),
    )
    .await;

    assert_refused(&world, &result, "escalation.denied");
}

#[tokio::test]
async fn the_deletion_of_a_role_that_the_actor_may_delete_passes_the_check() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = world
        .unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)])
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn the_deletion_of_a_role_with_grant_keys_the_actor_lacks_is_refused_and_offered() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = world
        .unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)])
        .await;

    assert!(
        matches!(result, Err(RepositoryError::Forbidden)),
        "{result:?}"
    );
    let offered = world.attempts.offered();
    let [attempt] = offered.as_slice() else {
        panic!("one rejected attempt expected: {offered:?}");
    };
    assert_eq!(attempt.action.as_str(), "role.delete");
    assert_eq!(attempt.reason.as_str(), "escalation.denied");
    assert_eq!(attempt.target.target_id(), PAYER_ROLE);
    assert_eq!(attempt.actor, user_actor());
    assert_eq!(attempt.occurred_at, now());
}

#[tokio::test]
async fn the_deletion_of_a_role_that_revokes_an_assignment_of_the_actor_is_refused() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = world
        .unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(ACTOR)])
        .await;

    assert!(
        matches!(result, Err(RepositoryError::Forbidden)),
        "{result:?}"
    );
    assert_eq!(world.attempts.offered().len(), 1);
}

#[tokio::test]
async fn an_iam_component_deletes_a_role_without_a_check() {
    let world = Setup::holding(&[]).build();

    let result = world
        .unit
        .check_role_deletion(
            &ActorRef::System(SystemComponent::Startup),
            payer_role(),
            vec![subject(ACTOR)],
        )
        .await;

    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn a_role_deletion_check_that_cannot_read_the_policy_is_unavailable() {
    let mut setup = Setup::holding(&[]);
    setup.policy = None;
    let world = setup.build();

    let result = world
        .unit
        .check_role_deletion(&user_actor(), payer_role(), vec![])
        .await;

    assert!(
        matches!(result, Err(RepositoryError::Unavailable(_))),
        "{result:?}"
    );
    assert_eq!(world.attempts.offered(), Vec::new());
}

fn user_actor() -> ActorRef {
    ActorRef::User(Uuid::parse(ACTOR).unwrap())
}

fn payer_role() -> RoleId {
    RoleId::parse(PAYER_ROLE).unwrap()
}

fn subject(id: &str) -> SubjectRef {
    SubjectRef::user(Uuid::parse(id).unwrap())
}

/// A policy reader that answers each read with the next policy of its queue and then repeats the
/// last one: the policy of an actor that changes between two reads.
#[derive(Debug)]
struct SequencedPolicyRead(Mutex<VecDeque<SubjectPolicy>>);

#[async_trait::async_trait]
impl PolicyReadRepository for SequencedPolicyRead {
    async fn read_subject_policy(
        &self,
        _subject: &SubjectRef,
    ) -> Result<SubjectPolicy, RepositoryError> {
        let mut queue = self.0.lock().unwrap();
        let policy = if queue.len() > 1 {
            queue.pop_front()
        } else {
            queue.front().cloned()
        };
        policy.ok_or(RepositoryError::NotFound)
    }

    async fn read_service_catalog(
        &self,
        _service: &ServiceName,
    ) -> Result<Option<ServiceCatalog>, RepositoryError> {
        Ok(None)
    }
}

/// The policy of the actor after a change of its roles: no grant, another policy version.
fn revoked_policy() -> SubjectPolicy {
    SubjectPolicy::new(
        policy_epoch(&mut TestRng::from_seed(11)),
        Vec::new(),
        BTreeMap::new(),
    )
}

/// A unit of work that reads the policies in `sequence`, one per read.
fn unit_reading(sequence: Vec<SubjectPolicy>) -> (GuardedUnitOfWork, Arc<FakeRejectedAttemptLog>) {
    let attempts = Arc::new(FakeRejectedAttemptLog::new());
    let mut payer = role(&mut TestRng::from_seed(7), "Payer", RoleKind::Custom)
        .parts()
        .clone();
    payer.id = RoleId::parse(PAYER_ROLE).unwrap();
    payer.grants = PermissionGrantSet::new([grant("rest:payment:GET /invoices")]).unwrap();
    let roles = Arc::new(FakeRoleRepository::holding(vec![payer]));
    let unit = unit_over(
        Arc::new(FakeIamUnitOfWork::new()),
        GuardReads {
            policy: Arc::new(SequencedPolicyRead(Mutex::new(sequence.into()))),
            roles: Arc::<FakeRoleRepository>::clone(&roles),
            rest_permissions: Arc::new(FakeRestPermissionRepository::new()),
            graphql_permissions: Arc::new(FakeGraphQlPermissionRepository::new()),
            rejected_attempts: Arc::<FakeRejectedAttemptLog>::clone(&attempts),
        },
        (roles, Vec::new()),
        now(),
    );
    (unit, attempts)
}

#[tokio::test]
async fn a_role_deletion_check_returns_the_basis_it_decided_on() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_payer_role(&[])
        .build();

    let decided = world
        .unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)])
        .await
        .unwrap()
        .unwrap();

    assert_eq!(decided.decided_version(), seeded_policy_epoch().version());
    assert_eq!(
        decided.policy(),
        &policy_of(&["iam:grant:*"], AssignmentScope::Global)
    );
    assert_eq!(
        decided.roles(),
        &[RoleBasis {
            role_id: payer_role(),
            version: Some(payer_version()),
        }]
    );
}

/// The version of the role that [`Setup::with_payer_role`] stores.
fn payer_version() -> EntityVersion {
    role(&mut TestRng::from_seed(7), "Payer", RoleKind::Custom)
        .parts()
        .version
}

/// The basis of a deletion of the Payer role decided on `grants`, with `version` as the version
/// the verdict read of the role.
fn deletion_basis(grants: &[&str], version: EntityVersion) -> DecisionBasis {
    DecisionBasis::new(actor(), policy_of(grants, AssignmentScope::Global)).with_role(RoleBasis {
        role_id: payer_role(),
        version: Some(version),
    })
}

#[tokio::test]
async fn a_confirmation_over_an_unchanged_basis_passes_without_deciding_again() {
    // The actor lacks the grant key of the role now, but nothing the verdict read has changed: as
    // in the transaction of a single change, an unchanged basis lets the verdict stand.
    let world = Setup::holding(&["iam:grant:core"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();

    let result = world
        .unit
        .confirm_role_deletion(
            &user_actor(),
            payer_role(),
            vec![subject(SUBJECT)],
            Some(deletion_basis(&["iam:grant:core"], payer_version())),
        )
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn a_confirmation_after_a_change_of_the_role_decides_again_and_refuses() {
    let world = Setup::holding(&["iam:grant:core"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();
    let stale = EntityVersion::new(payer_version().value().checked_add(1).unwrap()).unwrap();

    let result = world
        .unit
        .confirm_role_deletion(
            &user_actor(),
            payer_role(),
            vec![subject(SUBJECT)],
            Some(deletion_basis(&["iam:grant:core"], stale)),
        )
        .await;

    assert!(
        matches!(result, Err(RepositoryError::Forbidden)),
        "{result:?}"
    );
    assert_eq!(world.attempts.offered().len(), 1);
}

#[tokio::test]
async fn a_confirmation_after_an_unrelated_write_passes() {
    let world = Setup::holding(&["iam:grant:*"])
        .with_payer_role(&["rest:payment:GET /invoices"])
        .build();
    // Decided at an earlier policy version with the same catalogue epoch and the same rights.
    let current = policy_of(&["iam:grant:*"], AssignmentScope::Global);
    let seeded = seeded_policy_epoch();
    let earlier = iam_domain::PolicyEpoch::new(
        iam_domain::PolicyVersion::new(seeded.version().value().checked_add(5).unwrap()).unwrap(),
        seeded.digest(),
        seeded.log_epoch(),
        seeded.relay_epoch(),
        seeded.catalog_epoch(),
    )
    .unwrap();
    let decided_policy = SubjectPolicy::new(
        earlier,
        current.assignments().to_vec(),
        current.role_sets().clone(),
    );
    let decided = DecisionBasis::new(actor(), decided_policy).with_role(RoleBasis {
        role_id: payer_role(),
        version: Some(payer_version()),
    });

    let result = world
        .unit
        .confirm_role_deletion(
            &user_actor(),
            payer_role(),
            vec![subject(SUBJECT)],
            Some(decided),
        )
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(world.attempts.offered(), Vec::new());
}

#[tokio::test]
async fn a_confirmation_over_the_same_policy_passes() {
    let (unit, attempts) = unit_reading(vec![policy_of(&["iam:grant:*"], AssignmentScope::Global)]);
    let decided = unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)])
        .await
        .unwrap();

    let result = unit
        .confirm_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)], decided)
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(attempts.offered(), Vec::new());
}

#[tokio::test]
async fn a_confirmation_after_a_revocation_of_the_grant_keys_is_refused_and_offered() {
    let (unit, attempts) = unit_reading(vec![
        policy_of(&["iam:grant:*"], AssignmentScope::Global),
        revoked_policy(),
    ]);
    let decided = unit
        .check_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)])
        .await
        .unwrap();

    let result = unit
        .confirm_role_deletion(&user_actor(), payer_role(), vec![subject(SUBJECT)], decided)
        .await;

    assert!(
        matches!(result, Err(RepositoryError::Forbidden)),
        "{result:?}"
    );
    assert_eq!(attempts.offered().len(), 1);
}

#[tokio::test]
async fn an_iam_component_needs_no_confirmation() {
    let (unit, attempts) = unit_reading(vec![revoked_policy()]);

    let result = unit
        .confirm_role_deletion(
            &ActorRef::System(SystemComponent::Startup),
            payer_role(),
            vec![subject(ACTOR)],
            None,
        )
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(attempts.offered(), Vec::new());
}

/// A lock whose storage answers with a conflict, an error that is neither a failure of the storage
/// nor a refusal of the safeguard.
#[derive(Debug)]
struct ConflictingLock;

#[async_trait::async_trait]
impl StartupLock for ConflictingLock {
    async fn acquire(&self, _name: &str) -> Result<Box<dyn LockGuard>, RepositoryError> {
        Err(RepositoryError::Conflict)
    }
}

fn last_administrator_world(lock: Arc<dyn StartupLock>) -> World {
    let mut setup = Setup::holding(&["iam:grant:*"])
        .with_administrators(&[], vec![admin_assignment(FIRST_ADMIN)]);
    setup.startup_lock = lock;
    setup.build()
}

#[tokio::test]
async fn a_safeguard_whose_lock_storage_is_down_is_unavailable_with_the_cause() {
    let world = last_administrator_world(Arc::new(FakeStartupLock::failing()));

    let result = commit(
        &world,
        administrator_change(FIRST_ADMIN, AssignmentAttempt::Revoke),
    )
    .await;

    let Err(RepositoryError::Unavailable(source)) = result else {
        panic!("unavailable expected: {result:?}");
    };
    assert!(
        format!("{source:?}").contains("the lock storage is down"),
        "{source:?}"
    );
    assert_eq!(world.committed.committed(), Vec::<IamChange>::new());
}

#[tokio::test]
async fn any_other_failure_of_the_safeguard_is_unavailable_and_commits_nothing() {
    let world = last_administrator_world(Arc::new(ConflictingLock));

    let result = commit(
        &world,
        administrator_change(FIRST_ADMIN, AssignmentAttempt::Revoke),
    )
    .await;

    assert!(
        matches!(result, Err(RepositoryError::Unavailable(_))),
        "{result:?}"
    );
    assert_eq!(world.committed.committed(), Vec::<IamChange>::new());
}

#[test]
fn only_the_checks_of_assignments_name_assignments() {
    let role_id = payer_role();
    let held = admin_assignment(FIRST_ADMIN);
    let named = [
        role_deletion(&[SUBJECT, ACTOR]),
        assignment(SUBJECT),
        GuardCheck::AdministratorAssignment {
            held: Box::new(held.clone()),
            attempt: AssignmentAttempt::Revoke,
        },
        grants(&["iam:grant:*"]),
    ];
    let unnamed = [
        spec("payment", false),
        route_scope(&["payment"]),
        route(&["payment"], false),
        upstream(&["payment"], false),
    ];

    let subjects: Vec<usize> = named
        .iter()
        .map(|check| super::assignments_named(check).unwrap().0.len())
        .collect();

    assert_eq!(subjects, vec![2, 1, 1, 0]);
    assert_eq!(super::assignments_named(&named[3]).unwrap().1, role_id);
    assert_eq!(super::assignments_named(&named[1]).unwrap().1, role_id);
    assert_eq!(super::assignments_named(&named[2]).unwrap().1, held.role_id);
    for check in &unnamed {
        assert!(super::assignments_named(check).is_none(), "{check:?}");
    }
}

#[tokio::test]
async fn a_check_that_names_no_assignment_has_no_assignment_verdict() {
    let world = Setup::holding(&[]).build();
    let policy = policy_of(&[], AssignmentScope::Global);

    let verdict = world
        .unit
        .assignment_verdict(
            &spec("payment", false),
            &super::VerdictInput {
                actor: &actor(),
                policy: &policy,
                role: None,
                now: now(),
            },
        )
        .await
        .unwrap();

    assert!(verdict.is_none());
}

#[test]
fn a_value_that_breaks_a_domain_invariant_is_unavailable() {
    let error = super::unusable(iam_domain::InvalidIamValue::AuditActionFormat);

    assert!(
        matches!(error, RepositoryError::Unavailable(_)),
        "{error:?}"
    );
}
