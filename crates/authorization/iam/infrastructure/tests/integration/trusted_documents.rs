//! The trusted documents (ADR 0034, Epic 7): the `iam_trusted_documents` table, its repository and
//! the statement of the unit of work that writes it.

use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeStatement, ContentHasher as _, DecisionEffect, DocumentHash,
    FederationStatement, IamChange, IamUnitOfWork as _, RepositoryError, ServiceName,
    TrustedDocument, TrustedDocumentDraft, TrustedDocumentRepository as _, WriteMode,
};
use iam_infrastructure::{PgIamUnitOfWork, PgTrustedDocumentRepository, Sha256ContentHasher};
use sqlx::PgPool;
use test_support::seed::TestRng;
use test_support::unit_of_work::{iam_change, rebuilt};

const QUERY: &str = "query Me { me { id } }";

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn hash_of(document: &str) -> DocumentHash {
    DocumentHash::from(Sha256ContentHasher.hash(document.as_bytes()))
}

fn registered(document: &str, client_name: &str, created: u64) -> TrustedDocument {
    TrustedDocument::register(
        TrustedDocumentDraft {
            hash: hash_of(document).as_str(),
            client_name,
            document: document.to_owned(),
        },
        ActorRef::Service(ServiceName::new("admin-console").unwrap()),
        at(created),
        &Sha256ContentHasher,
    )
    .unwrap()
}

fn save(document: TrustedDocument) -> ChangeStatement {
    ChangeStatement::SaveFederation(Box::new(FederationStatement::SaveTrustedDocument(document)))
}

/// A change that affects decisions and runs `statements`.
fn change_with(rng: &mut TestRng, statements: Vec<ChangeStatement>) -> IamChange {
    rebuilt(&iam_change(rng, DecisionEffect::Affected, 1), |parts| {
        parts.statements = statements;
    })
}

async fn commit(pool: &PgPool, change: IamChange) -> Result<(), RepositoryError> {
    PgIamUnitOfWork::new(pool.clone())
        .commit(change, WriteMode::Published)
        .await
        .map(|_receipt| ())
}

async fn row_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM iam_trusted_documents")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_saved_trusted_document_is_read_back_with_its_client_creator_and_time(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let document = registered(QUERY, "web-app", 1_700_000_000);

    commit(&pool, change_with(&mut rng, vec![save(document.clone())]))
        .await
        .unwrap();

    let repository = PgTrustedDocumentRepository::new(pool.clone());
    let stored = repository.find(&hash_of(QUERY)).await.unwrap();
    assert_eq!(stored, Some(document));
    assert_eq!(repository.find(&hash_of("{ a }")).await.unwrap(), None);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_second_save_of_the_same_hash_and_document_changes_nothing(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let first = registered(QUERY, "web-app", 1_700_000_000);
    commit(&pool, change_with(&mut rng, vec![save(first.clone())]))
        .await
        .unwrap();
    let again = registered(QUERY, "ios-app", 1_700_000_100);

    commit(&pool, change_with(&mut rng, vec![save(again)]))
        .await
        .unwrap();

    let repository = PgTrustedDocumentRepository::new(pool.clone());
    assert_eq!(repository.find(&hash_of(QUERY)).await.unwrap(), Some(first));
    assert_eq!(row_count(&pool).await, 1);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_change_that_rolls_back_leaves_no_trusted_document(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let stored = change_with(&mut rng, vec![]);
    commit(&pool, stored.clone()).await.unwrap();
    // The trusted-document write runs, then the receipt of the reused change id refuses the change.
    let refused = rebuilt(
        &change_with(&mut rng, vec![save(registered(QUERY, "web-app", 10))]),
        |parts| {
            parts.change_id = stored.parts().change_id;
        },
    );

    let outcome = commit(&pool, refused).await;

    assert!(matches!(outcome, Err(RepositoryError::AlreadyExists)));
    let repository = PgTrustedDocumentRepository::new(pool.clone());
    assert_eq!(repository.find(&hash_of(QUERY)).await.unwrap(), None);
    assert_eq!(row_count(&pool).await, 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_table_refuses_a_hash_that_is_not_the_sha256_of_the_document(pool: PgPool) {
    let error = sqlx::query(
        "INSERT INTO iam_trusted_documents (hash, client_name, document, created_by, created_at) \
         VALUES ($1, 'web-app', $2, 'system:startup', now())",
    )
    .bind("ab".repeat(32))
    .bind(QUERY)
    .execute(&pool)
    .await
    .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("iam_trusted_documents_hash_check")
    );
    assert_eq!(row_count(&pool).await, 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_table_refuses_a_client_name_outside_the_pattern_or_a_document_above_64_kib(
    pool: PgPool,
) {
    let large = format!("{QUERY}{}", " ".repeat(TrustedDocument::MAX_DOCUMENT_BYTES));
    for (client_name, document, constraint) in [
        (
            "Web",
            QUERY.to_owned(),
            "iam_trusted_documents_client_name_check",
        ),
        (
            "",
            QUERY.to_owned(),
            "iam_trusted_documents_client_name_check",
        ),
        ("web-app", large, "iam_trusted_documents_document_check"),
    ] {
        let error = sqlx::query(
            "INSERT INTO iam_trusted_documents (hash, client_name, document, created_by, \
             created_at) VALUES (encode(sha256(convert_to($2, 'UTF8')), 'hex'), $1, $2, \
             'system:startup', now())",
        )
        .bind(client_name)
        .bind(&document)
        .execute(&pool)
        .await
        .unwrap_err();

        assert!(error.to_string().contains(constraint), "{error}");
    }
}
