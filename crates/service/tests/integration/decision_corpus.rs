//! The decision corpus of FR-10 decided through both policy sources (Story 9.1, NFR-16): the
//! corpus state is written through the unit of work of `PostgreSQL`, its state rows are replayed
//! into the policy snapshot builder, and every case is decided over `PgPolicyReadRepository` and
//! over the snapshot (`SnapshotPolicyReads`, the reads of the gateway). Both must give the verdict
//! that the corpus names, which is the proof that the gateway and `iam-control` decide alike.
//!
//! The cases are the ones of the domain's unit test: both read the same data file.

#[path = "../../../authorization/iam/domain/src/policy/decision_policy/tests/corpus_cases.rs"]
mod corpus_cases;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_application::{
    AccessDecisionService, FreshnessState, ServiceCatalogLoader, SnapshotPolicyReads,
};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AssignmentExpiry, AssignmentScope, BootClock as _, ChangeStatement, DecisionEffect,
    DecisionPolicy, DecisionReason, DecisionRequest, DecisionVerdict, EntityVersion, FreshnessRule,
    IamUnitOfWork as _, LogEpoch, PermissionFlags, PermissionGrant, PermissionGrantSet,
    PermissionKey, PolicyDigestValue, PolicyReadRepository, PolicyVersion, PolicyView, ProjectId,
    RelayEpoch, RequiredKey, Role, RoleKind, RoleParts, RoleStatement, ScopeSet, StateKey,
    SubjectRef, UserRole, UserRoleParts, UserRoleStatement, VersionedRecord, WriteMode,
};
use iam_infrastructure::{
    ApplyOutcome, ArcSwapPolicySnapshot, JsonStateRecordCodec, MatchitRouteTableCompiler,
    PUBLISH_INTERVAL, PgIamUnitOfWork, PgPolicyReadRepository, PolicySnapshotBuilder,
    Sha256PolicyDigest, SnapshotPorts,
};
use shared_domain::Clock;
use sqlx::{PgPool, Row as _};
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::role::{role, role_writer};
use test_support::seed::TestRng;
use test_support::token::FakeTokenRepository;
use test_support::unit_of_work::{iam_change, rebuilt};
use test_support::user_role::{user_role, user_subject};

use corpus_cases::{Assign, CORPUS, Case, Denial, Expect, Expiry};

/// The decision instant of every case: the expiries of the corpus are relative to it.
const NOW: u64 = 1_800_000_000;

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn project(number: u8) -> ProjectId {
    ProjectId::parse(&format!("00000000-0000-7000-8000-0000000002{number:02x}")).unwrap()
}

fn expiry_of(expiry: Expiry) -> Option<SystemTime> {
    match expiry {
        Expiry::Never => None,
        Expiry::Passed => Some(at(NOW - 60)),
        Expiry::AtNow => Some(at(NOW)),
        Expiry::Later => Some(at(NOW + 60)),
    }
}

fn expected(expect: Expect) -> DecisionVerdict {
    match expect {
        Expect::AllowAll => DecisionVerdict::allow(ScopeSet::All),
        Expect::AllowIn(numbers) => DecisionVerdict::allow(ScopeSet::Projects(
            numbers
                .iter()
                .copied()
                .map(project)
                .collect::<BTreeSet<_>>(),
        )),
        Expect::Deny(denial, denied) => {
            let reason = match denial {
                Denial::PermissionMissing => DecisionReason::PermissionMissing,
                Denial::ScopeMissing => DecisionReason::ScopeMissing,
            };
            DecisionVerdict::deny(reason, denied.iter().map(|key| (*key).to_owned()).collect())
        }
    }
}

fn required_keys(case: &Case) -> Vec<RequiredKey> {
    case.keys
        .iter()
        .map(|(key, sensitive)| {
            let flags = if *sensitive {
                PermissionFlags::NONE.with_sensitive()
            } else {
                PermissionFlags::NONE
            };
            RequiredKey::new(PermissionKey::parse(key).unwrap(), flags)
        })
        .collect()
}

async fn commit(pool: &PgPool, rng: &mut TestRng, statements: Vec<ChangeStatement>) {
    let change = rebuilt(&iam_change(rng, DecisionEffect::Affected, 0), |parts| {
        parts.statements = statements;
    });
    PgIamUnitOfWork::new(pool.clone())
        .commit(change, WriteMode::Published)
        .await
        .unwrap();
}

fn insert_role(rng: &mut TestRng, role: &Role) -> ChangeStatement {
    ChangeStatement::SaveRole(Box::new(RoleStatement::insert(role, role_writer(rng))))
}

/// The roles of a case, written through the unit of work with every grant active, by the number
/// the case gives them.
async fn seed_roles(
    pool: &PgPool,
    rng: &mut TestRng,
    index: usize,
    case: &Case,
) -> BTreeMap<u8, Role> {
    let mut roles = BTreeMap::new();
    for (number, active, orphaned) in case.roles {
        let grants = active
            .iter()
            .chain(orphaned.iter())
            .map(|text| PermissionGrant::parse(text).unwrap());
        let base = role(
            rng,
            &format!("Case {index} role {number}"),
            RoleKind::Custom,
        );
        let stored = Role::restore(RoleParts {
            grants: PermissionGrantSet::new(grants).unwrap(),
            ..base.parts().clone()
        });
        let insert = insert_role(rng, &stored);
        commit(pool, rng, vec![insert]).await;
        roles.insert(*number, stored);
    }
    roles
}

/// Orphans the orphaned grants of the case, as a catalogue change does, and publishes the role
/// again so that the state rows carry the orphaned status.
async fn orphan_grants(pool: &PgPool, rng: &mut TestRng, case: &Case, roles: &BTreeMap<u8, Role>) {
    for (number, _active, orphaned) in case.roles.iter().filter(|spec| !spec.2.is_empty()) {
        let stored = roles.get(number).unwrap();
        let keys: Vec<String> = orphaned.iter().map(|key| (*key).to_owned()).collect();
        sqlx::query(
            "UPDATE iam_role_permissions SET active = FALSE, orphaned_at = now()
            WHERE role_id = $1 AND permission_key = ANY($2)",
        )
        .bind(stored.parts().id.as_uuid().as_uuid())
        .bind(keys)
        .execute(pool)
        .await
        .unwrap();
        let republished = Role::restore(RoleParts {
            version: EntityVersion::new(2).unwrap(),
            updated_at: stored
                .parts()
                .updated_at
                .checked_add(Duration::from_secs(1))
                .unwrap(),
            ..stored.parts().clone()
        });
        let statement =
            RoleStatement::update(&republished, EntityVersion::INITIAL, role_writer(rng));
        commit(
            pool,
            rng,
            vec![ChangeStatement::SaveRole(Box::new(statement))],
        )
        .await;
    }
}

fn assignment_of(
    rng: &mut TestRng,
    roles: &BTreeMap<u8, Role>,
    subject: &SubjectRef,
    assign: Assign,
) -> UserRole {
    let Assign(number, project_number, expiry) = assign;
    let scope = project_number.map_or(AssignmentScope::Global, |value| {
        AssignmentScope::Project(project(value))
    });
    let base = user_role(
        rng,
        roles.get(&number).unwrap().parts().id,
        subject.clone(),
        scope,
    );
    UserRole::restore(UserRoleParts {
        expires_at: expiry_of(expiry).map(AssignmentExpiry::restore),
        ..base.parts().clone()
    })
}

/// Writes the state of a case for a new subject and returns the subject.
async fn seed_case(pool: &PgPool, rng: &mut TestRng, index: usize, case: &Case) -> SubjectRef {
    let subject = user_subject(rng);
    let roles = seed_roles(pool, rng, index, case).await;
    orphan_grants(pool, rng, case, &roles).await;
    // An assignment of a role that no row holds cannot be stored under the foreign key; the state
    // it stands for is the one without the assignment, which decides the same way.
    let assignments: Vec<ChangeStatement> = case
        .assignments
        .iter()
        .filter(|Assign(number, _project, _expiry)| roles.contains_key(number))
        .map(|assign| {
            let stored = assignment_of(rng, &roles, &subject, *assign);
            ChangeStatement::SaveUserRole(Box::new(UserRoleStatement::insert(&stored)))
        })
        .collect();
    if !assignments.is_empty() {
        commit(pool, rng, assignments).await;
    }
    subject
}

/// One state row of the policy topic as the relay would publish it.
fn record_of(row: &sqlx::postgres::PgRow) -> VersionedRecord {
    let key: String = row.try_get("record_key").unwrap();
    let digest: Vec<u8> = row.try_get("digest_after").unwrap();
    let seq: i32 = row.try_get("seq").unwrap();
    let count: i32 = row.try_get("count").unwrap();
    VersionedRecord {
        key: StateKey::parse(&key).unwrap(),
        payload: row.try_get("payload").unwrap(),
        version: PolicyVersion::new(row.try_get("policy_version").unwrap()).unwrap(),
        seq: u32::try_from(seq).unwrap(),
        count: u32::try_from(count).unwrap(),
        digest_after: PolicyDigestValue::new(&digest).unwrap(),
        log_epoch: LogEpoch::new(row.try_get("log_epoch").unwrap()).unwrap(),
        relay_epoch: RelayEpoch::new(1).unwrap(),
    }
}

/// The reads of the gateway over a snapshot that was built from the state rows of the database in
/// the order of the outbox, with the digest that the database holds.
async fn snapshot_reads(pool: &PgPool) -> Arc<SnapshotPolicyReads> {
    let boot_clock = Arc::new(FakeBootClock::new());
    let cell = Arc::new(ArcSwapPolicySnapshot::new());
    let mut builder = PolicySnapshotBuilder::new(
        SnapshotPorts {
            codec: Arc::new(JsonStateRecordCodec),
            digest: Arc::new(Sha256PolicyDigest),
            compiler: Arc::new(MatchitRouteTableCompiler),
            boot_clock: Arc::<FakeBootClock>::clone(&boot_clock),
        },
        Arc::clone(&cell),
        PUBLISH_INTERVAL,
    );
    let rows = sqlx::query(
        "SELECT record_key, payload, policy_version, seq, count, digest_after, log_epoch
        FROM iam_outbox WHERE kind = 'state' ORDER BY position",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for row in &rows {
        let outcome = builder.offer(record_of(row));
        assert!(
            matches!(
                outcome,
                ApplyOutcome::Pending { .. } | ApplyOutcome::Applied { .. }
            ),
            "{outcome:?}"
        );
    }
    assert!(builder.flush(), "the replay left nothing to publish");
    let stored: Vec<u8> = sqlx::query_scalar("SELECT digest FROM iam_policy_epoch WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        builder.digest().as_bytes().to_vec(),
        stored,
        "the replayed rows lead to the digest of PostgreSQL"
    );
    let view: Arc<dyn PolicyView> = cell;
    reads_over(view, &boot_clock)
}

/// The reads of the gateway over `view`, whose pod is proven fresh on `boot_clock` now.
pub(crate) fn reads_over(
    view: Arc<dyn PolicyView>,
    boot_clock: &Arc<FakeBootClock>,
) -> Arc<SnapshotPolicyReads> {
    let freshness = FreshnessState::new(
        FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(boot_clock),
    );
    let published = view.current().unwrap();
    freshness.attach(
        FreshnessProof {
            taken_at: boot_clock.now(),
            watermark: 1,
        },
        published.version(),
    );
    Arc::new(SnapshotPolicyReads::new(view, Arc::new(freshness)))
}

/// The decision service over `policy`, deciding at the corpus instant.
fn service_over(policy: Arc<dyn PolicyReadRepository>) -> AccessDecisionService {
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(at(NOW)));
    AccessDecisionService::new(
        Arc::new(FakeTokenRepository::new()),
        ServiceCatalogLoader::new(Arc::clone(&policy)),
        policy,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    )
}

/// The verdict of the decision rule over the policy that `policy` reads for `subject`.
async fn rule_verdict(
    policy: &dyn PolicyReadRepository,
    subject: &SubjectRef,
    case: &Case,
) -> DecisionVerdict {
    let read = policy.read_subject_policy(subject).await.unwrap();
    DecisionPolicy::decide(&DecisionRequest {
        assignments: read.assignments(),
        role_sets: read.role_sets(),
        required: &required_keys(case),
        project: case.project.map(project),
        now: at(NOW),
    })
}

/// The cases that name no project also go through the decision service, which decides the keys of
/// the corpus without a catalogue.
async fn service_verdict(
    service: &AccessDecisionService,
    subject: &SubjectRef,
    case: &Case,
) -> Option<DecisionVerdict> {
    if case.project.is_some() {
        return None;
    }
    let (outcome, _trace) = service
        .decide_required_traced(subject.clone(), &required_keys(case))
        .await;
    Some(outcome.verdict().clone())
}

/// What the two sources decided for one case, as `(source, verdict)` pairs.
async fn verdicts(
    sources: &[(&'static str, Arc<dyn PolicyReadRepository>)],
    subject: &SubjectRef,
    case: &Case,
) -> Vec<(&'static str, DecisionVerdict)> {
    let mut decided = Vec::new();
    for (name, policy) in sources {
        decided.push((*name, rule_verdict(policy.as_ref(), subject, case).await));
        let service = service_over(Arc::clone(policy));
        if let Some(verdict) = service_verdict(&service, subject, case).await {
            decided.push((*name, verdict));
        }
    }
    decided
}

/// The corpus state of every case, written for a subject of its own; the subjects in the order of
/// the corpus.
pub(crate) async fn seed_corpus(pool: &PgPool, rng: &mut TestRng) -> Vec<SubjectRef> {
    let mut subjects = Vec::new();
    for (index, case) in CORPUS.iter().enumerate() {
        subjects.push(seed_case(pool, rng, index, case).await);
    }
    subjects
}

/// The sources that decided a case otherwise than the corpus says, one line each.
pub(crate) async fn mismatches(
    sources: &[(&'static str, Arc<dyn PolicyReadRepository>)],
    subjects: &[SubjectRef],
) -> Vec<String> {
    let mut wrong = Vec::new();
    for (case, subject) in CORPUS.iter().zip(subjects) {
        let want = expected(case.expect);
        for (source, got) in verdicts(sources, subject, case).await {
            if got != want {
                wrong.push(format!(
                    "{}: {source} decided {got:?}, expected {want:?}",
                    case.name
                ));
            }
        }
    }
    wrong
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn every_corpus_case_is_decided_alike_through_postgresql_and_the_snapshot(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let subjects = seed_corpus(&pool, &mut rng).await;
    let postgres: Arc<dyn PolicyReadRepository> =
        Arc::new(PgPolicyReadRepository::new(pool.clone()));
    let snapshot: Arc<dyn PolicyReadRepository> = snapshot_reads(&pool).await;
    let sources = [("postgresql", postgres), ("snapshot", snapshot)];

    let wrong = mismatches(&sources, &subjects).await;

    assert_eq!(wrong, Vec::<String>::new());
}
