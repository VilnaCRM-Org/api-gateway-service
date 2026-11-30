//! The basis of a guard verdict in the transaction of its change (FR-24, FR-25): a change decided
//! on the policy of its actor commits after concurrent writes that leave that policy alone, and is
//! refused as a conflict when the actor's assignments, the grants of its roles, a role the verdict
//! read or the catalogue epoch changed in between.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use iam_domain::{
    AssignmentScope, ChangeStatement, DecisionBasis, DecisionEffect, EntityVersion, IamChange,
    IamUnitOfWork as _, PermissionGrant, PermissionGrantSet, PolicyReadRepository as _,
    RepositoryError, Role, RoleBasis, RoleKind, RoleParts, RoleStatement, SubjectRef, UserRole,
    UserRoleParts, UserRoleStatement, WriteMode,
};
use iam_infrastructure::{PgIamUnitOfWork, PgPolicyReadRepository};
use sqlx::PgPool;
use test_support::role::{role, role_writer};
use test_support::seed::TestRng;
use test_support::unit_of_work::{iam_change, rebuilt};
use test_support::user_role::{user_role, user_subject};

/// Numbers the roles the guarded changes create, so that their names stay unique.
static CREATED: AtomicU32 = AtomicU32::new(0);

fn created_role(rng: &mut TestRng) -> Role {
    let number = CREATED.fetch_add(1, Ordering::Relaxed);
    role(rng, &format!("Created {number}"), RoleKind::Custom)
}

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .unwrap()
}

fn changing(rng: &mut TestRng, statements: Vec<ChangeStatement>) -> IamChange {
    rebuilt(&iam_change(rng, DecisionEffect::Affected, 0), |parts| {
        parts.statements = statements;
    })
}

fn granting(rng: &mut TestRng, name: &str, keys: &[&str]) -> Role {
    let parts = role(rng, name, RoleKind::Custom).parts().clone();
    Role::restore(RoleParts {
        grants: PermissionGrantSet::new(
            keys.iter().map(|key| PermissionGrant::parse(key).unwrap()),
        )
        .unwrap(),
        ..parts
    })
}

fn insert_role(rng: &mut TestRng, role: &Role) -> ChangeStatement {
    ChangeStatement::SaveRole(Box::new(RoleStatement::insert(role, role_writer(rng))))
}

/// `role` at version 2 with `keys` as its grants.
fn regrant(rng: &mut TestRng, role: &RoleParts, keys: &[&str]) -> ChangeStatement {
    let changed = Role::restore(RoleParts {
        grants: PermissionGrantSet::new(
            keys.iter().map(|key| PermissionGrant::parse(key).unwrap()),
        )
        .unwrap(),
        version: EntityVersion::new(2).unwrap(),
        updated_at: at(),
        ..role.clone()
    });
    ChangeStatement::SaveRole(Box::new(RoleStatement::update(
        &changed,
        EntityVersion::INITIAL,
        role_writer(rng),
    )))
}

fn assign(user_role: &UserRole) -> ChangeStatement {
    ChangeStatement::SaveUserRole(Box::new(UserRoleStatement::insert(user_role)))
}

fn revoke(parts: &UserRoleParts) -> ChangeStatement {
    let revoked = UserRoleParts {
        version: EntityVersion::new(2).unwrap(),
        updated_at: at(),
        revoked_at: Some(at()),
        ..parts.clone()
    };
    ChangeStatement::SaveUserRole(Box::new(UserRoleStatement::update(
        &UserRole::restore(revoked),
        EntityVersion::INITIAL,
    )))
}

/// Two administrators, each holding a role of their own, and a third role that neither holds.
struct World {
    unit: Arc<PgIamUnitOfWork>,
    policies: PgPolicyReadRepository,
    first: SubjectRef,
    second: SubjectRef,
    first_role: RoleParts,
    first_assignment: UserRoleParts,
    other_role: RoleParts,
}

async fn seeded(pool: &PgPool, rng: &mut TestRng) -> World {
    let unit = PgIamUnitOfWork::new(pool.clone());
    let first_role = granting(rng, "First grantor", &["iam:grant:*"]);
    let second_role = granting(rng, "Second grantor", &["iam:grant:*"]);
    let other_role = granting(rng, "Other", &["rest:core:GET /users"]);
    let (first, second) = (user_subject(rng), user_subject(rng));
    let global = AssignmentScope::Global;
    let first_assignment = user_role(rng, first_role.parts().id, first.clone(), global);
    let second_assignment = user_role(rng, second_role.parts().id, second.clone(), global);
    let statements = vec![
        insert_role(rng, &first_role),
        insert_role(rng, &second_role),
        insert_role(rng, &other_role),
        assign(&first_assignment),
        assign(&second_assignment),
    ];
    unit.commit(changing(rng, statements), WriteMode::Published)
        .await
        .unwrap();
    World {
        unit: Arc::new(unit),
        policies: PgPolicyReadRepository::new(pool.clone()),
        first,
        second,
        first_role: first_role.parts().clone(),
        first_assignment: first_assignment.parts().clone(),
        other_role: other_role.parts().clone(),
    }
}

impl World {
    /// The basis of a verdict for `actor` read now.
    async fn basis(&self, actor: &SubjectRef) -> DecisionBasis {
        let policy = self.policies.read_subject_policy(actor).await.unwrap();
        DecisionBasis::new(actor.clone(), policy)
    }

    /// Commits a change of a new role that expects `basis`.
    async fn guarded(
        &self,
        rng: &mut TestRng,
        basis: DecisionBasis,
    ) -> Result<(), RepositoryError> {
        let created = created_role(rng);
        let statement = insert_role(rng, &created);
        let change = changing(rng, vec![statement]).expecting_decision_basis(basis);
        self.unit
            .commit(change, WriteMode::Published)
            .await
            .map(|_receipt| ())
    }

    async fn write(&self, rng: &mut TestRng, statements: Vec<ChangeStatement>) {
        self.unit
            .commit(changing(rng, statements), WriteMode::Published)
            .await
            .unwrap();
    }
}

async fn version(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT version FROM iam_policy_epoch WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_verdict_commits_after_concurrent_writes_that_leave_the_actor_rights_alone(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let basis = world.basis(&world.first).await;
    let statement = regrant(&mut rng, &world.other_role, &["rest:core:POST /users"]);

    world.write(&mut rng, vec![statement]).await;
    let decided = basis.decided_version().value();

    world.guarded(&mut rng, basis).await.unwrap();

    assert_eq!(version(&pool).await, decided.checked_add(2).unwrap());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn verdicts_of_two_administrators_decided_at_one_version_all_commit(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let mut bases = Vec::new();
    for _ in 0..4 {
        bases.push(world.basis(&world.first).await);
        bases.push(world.basis(&world.second).await);
    }
    let decided = bases[0].decided_version().value();
    let mut tasks = Vec::new();
    for basis in bases {
        let created = created_role(&mut rng);
        let statement = insert_role(&mut rng, &created);
        let change = changing(&mut rng, vec![statement]).expecting_decision_basis(basis);
        let unit = Arc::clone(&world.unit);
        tasks.push(tokio::spawn(async move {
            unit.commit(change, WriteMode::Published)
                .await
                .map(|_receipt| ())
        }));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }

    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(version(&pool).await, decided.checked_add(8).unwrap());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_verdict_whose_actor_lost_its_assignment_in_between_is_refused(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let basis = world.basis(&world.first).await;
    let statement = revoke(&world.first_assignment);
    world.write(&mut rng, vec![statement]).await;
    let before = version(&pool).await;

    let error = world.guarded(&mut rng, basis).await.unwrap_err();

    assert!(matches!(error, RepositoryError::Conflict), "{error:?}");
    assert_eq!(version(&pool).await, before);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_verdict_whose_actor_role_lost_a_grant_in_between_is_refused(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let basis = world.basis(&world.first).await;
    let statement = regrant(&mut rng, &world.first_role, &["iam:grant:core"]);
    world.write(&mut rng, vec![statement]).await;

    let error = world.guarded(&mut rng, basis).await.unwrap_err();

    assert!(matches!(error, RepositoryError::Conflict), "{error:?}");
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_verdict_whose_read_role_changed_in_between_is_refused(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let reading = RoleBasis {
        role_id: world.other_role.id,
        version: Some(EntityVersion::INITIAL),
    };
    let unchanged = world.basis(&world.second).await.with_role(reading);
    let stale = world.basis(&world.second).await.with_role(reading);
    let created = created_role(&mut rng);
    let unrelated = insert_role(&mut rng, &created);
    world.write(&mut rng, vec![unrelated]).await;

    world.guarded(&mut rng, unchanged).await.unwrap();
    let statement = regrant(&mut rng, &world.other_role, &["rest:core:POST /users"]);
    world.write(&mut rng, vec![statement]).await;
    let error = world.guarded(&mut rng, stale).await.unwrap_err();

    assert!(matches!(error, RepositoryError::Conflict), "{error:?}");
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_verdict_read_before_a_new_catalogue_epoch_is_refused(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let basis = world.basis(&world.first).await;
    sqlx::query(
        "UPDATE iam_policy_epoch SET catalog_epoch = catalog_epoch + 1, version = version + 1 WHERE id = 1",
    )
    .execute(&pool)
    .await
    .unwrap();

    let error = world.guarded(&mut rng, basis).await.unwrap_err();

    assert!(matches!(error, RepositoryError::Conflict), "{error:?}");
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_verdict_at_the_locked_version_commits_although_unversioned_state_changed(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let basis = world.basis(&world.first).await;
    let decided = basis.decided_version().value();
    // The assignment of the actor is revoked behind the unit of work, without a policy version:
    // a read of the actor's policy would see it and refuse the change, so the change commits only
    // when the transaction, which locks the version the verdict read, reads nothing more.
    sqlx::query("UPDATE iam_user_roles SET revoked_at = now() WHERE subject_id = $1")
        .bind(world.first.id().to_string())
        .execute(&pool)
        .await
        .unwrap();

    world.guarded(&mut rng, basis).await.unwrap();

    assert_eq!(version(&pool).await, decided.checked_add(1).unwrap());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_stored_role_version_that_is_not_a_version_makes_the_confirmation_unavailable(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let world = seeded(&pool, &mut rng).await;
    let reading = RoleBasis {
        role_id: world.other_role.id,
        version: Some(EntityVersion::INITIAL),
    };
    let basis = world.basis(&world.first).await.with_role(reading);
    sqlx::query("UPDATE iam_policy_epoch SET version = version + 1 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE iam_roles DROP CONSTRAINT iam_roles_version_check")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE iam_roles SET version = 0 WHERE id = $1::uuid")
        .bind(world.other_role.id.to_string())
        .execute(&pool)
        .await
        .unwrap();

    let error = world.guarded(&mut rng, basis).await.unwrap_err();

    assert!(
        matches!(error, RepositoryError::Unavailable(_)),
        "{error:?}"
    );
}
