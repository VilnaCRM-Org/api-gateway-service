//! `PgIamUnitOfWork::commit_batch`: one transaction for a batch of changes, a savepoint per
//! change, the policy versions taken in order, and the effect of a refused change on the rest.

use iam_domain::{
    DecisionEffect, EventValue, IamChange, IamUnitOfWork as _, PolicyVersion, RepositoryError,
    WriteMode,
};
use iam_infrastructure::PgIamUnitOfWork;
use sqlx::PgPool;
use test_support::seed::TestRng;
use test_support::unit_of_work::{iam_change, rebuilt};

/// The policy version, the outbox event rows, the audit records and the receipts.
async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT version FROM iam_policy_epoch WHERE id = 1), \
         (SELECT count(*) FROM iam_outbox WHERE kind = 'event'), \
         (SELECT count(*) FROM iam_security_audit_events), \
         (SELECT count(*) FROM iam_change_receipts)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

fn versions(outcomes: &[Result<iam_domain::ChangeReceipt, RepositoryError>]) -> Vec<Option<i64>> {
    outcomes
        .iter()
        .map(|outcome| {
            outcome
                .as_ref()
                .ok()
                .and_then(iam_domain::ChangeReceipt::policy_version)
                .map(PolicyVersion::value)
        })
        .collect()
}

fn affecting(rng: &mut TestRng) -> IamChange {
    iam_change(rng, DecisionEffect::Affected, 1)
}

/// The change with the id and the events of `first`: a duplicate once `first` is stored.
fn duplicate_of(rng: &mut TestRng, first: &IamChange) -> IamChange {
    rebuilt(&affecting(rng), |parts| {
        parts.change_id = first.parts().change_id;
    })
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_changes_of_a_batch_take_consecutive_versions_in_order_and_commit_together(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let changes = vec![
        affecting(&mut rng),
        affecting(&mut rng),
        affecting(&mut rng),
    ];

    let outcomes = PgIamUnitOfWork::new(pool.clone())
        .commit_batch(changes, WriteMode::Published)
        .await
        .unwrap();

    assert_eq!(versions(&outcomes), [Some(1), Some(2), Some(3)]);
    assert_eq!(counts(&pool).await, (3, 3, 3, 3));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_change_that_is_refused_for_good_rolls_back_only_itself(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let first = affecting(&mut rng);
    let duplicate = duplicate_of(&mut rng, &first);
    let last = affecting(&mut rng);
    let unit = PgIamUnitOfWork::new(pool.clone());

    let outcomes = unit
        .commit_batch(vec![first, duplicate, last], WriteMode::Published)
        .await
        .unwrap();

    let [Ok(one), Err(RepositoryError::AlreadyExists), Ok(two)] = outcomes.as_slice() else {
        panic!("applied, duplicate, applied; found {outcomes:?}");
    };
    assert_eq!(one.policy_version().map(PolicyVersion::value), Some(1));
    assert_eq!(two.policy_version().map(PolicyVersion::value), Some(2));
    assert_eq!(counts(&pool).await, (2, 2, 2, 2));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_refusal_of_the_data_rolls_back_only_its_change_and_the_batch_goes_on(pool: PgPool) {
    let mut rng = TestRng::from_env();
    // The version one below its largest value: the second change that affects decisions overflows
    // it, a data exception of PostgreSQL (SQLSTATE 22003) that no retry changes.
    sqlx::query("UPDATE iam_policy_epoch SET version = 9223372036854775806")
        .execute(&pool)
        .await
        .unwrap();
    let first = affecting(&mut rng);
    let overflowing = affecting(&mut rng);
    let neutral = iam_change(&mut rng, DecisionEffect::Unaffected, 1);

    let outcomes = PgIamUnitOfWork::new(pool.clone())
        .commit_batch(vec![first, overflowing, neutral], WriteMode::Published)
        .await
        .unwrap();

    let [Ok(one), Err(RepositoryError::Refused(_)), Ok(two)] = outcomes.as_slice() else {
        panic!("applied, refused, applied; found {outcomes:?}");
    };
    assert_eq!(
        one.policy_version().map(PolicyVersion::value),
        Some(i64::MAX)
    );
    assert_eq!(two.policy_version(), None);
    assert_eq!(counts(&pool).await, (i64::MAX, 2, 2, 2));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_failure_that_a_retry_may_change_ends_the_batch_and_the_changes_before_it_commit(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let first = affecting(&mut rng);
    let oversized = rebuilt(&affecting(&mut rng), |parts| {
        let envelope = parts.events[0].parts().clone();
        let data = envelope
            .data
            .clone()
            .with("padding", EventValue::Text("a".repeat(65_536)))
            .unwrap();
        parts.events = vec![
            iam_domain::EventEnvelope::new(iam_domain::EventEnvelopeParts { data, ..envelope })
                .unwrap(),
        ];
    });
    let never_tried = affecting(&mut rng);

    let outcomes = PgIamUnitOfWork::new(pool.clone())
        .commit_batch(vec![first, oversized, never_tried], WriteMode::Published)
        .await
        .unwrap();

    let [Ok(one), Err(RepositoryError::Unavailable(_))] = outcomes.as_slice() else {
        panic!("applied, then the failure; found {outcomes:?}");
    };
    assert_eq!(one.policy_version().map(PolicyVersion::value), Some(1));
    assert_eq!(counts(&pool).await, (1, 1, 1, 1));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_empty_batch_commits_nothing(pool: PgPool) {
    let outcomes = PgIamUnitOfWork::new(pool.clone())
        .commit_batch(Vec::new(), WriteMode::Published)
        .await
        .unwrap();

    assert!(outcomes.is_empty());
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}
