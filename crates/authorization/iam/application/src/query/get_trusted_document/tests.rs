use std::sync::Arc;

use iam_domain::{DocumentHash, TrustedDocumentRepository};
use shared_domain::{Query as _, QueryHandler as _};
use test_support::trusted_document::{FakeTrustedDocumentRepository, trusted_document};

use super::{GetTrustedDocumentQuery, GetTrustedDocumentQueryHandler};
use crate::error::IamError;

fn hash(fill: char) -> DocumentHash {
    DocumentHash::new(&fill.to_string().repeat(64)).unwrap()
}

fn handler(repository: FakeTrustedDocumentRepository) -> GetTrustedDocumentQueryHandler {
    let documents: Arc<dyn TrustedDocumentRepository> = Arc::new(repository);
    GetTrustedDocumentQueryHandler::new(documents)
}

#[test]
fn the_query_is_named_after_its_type() {
    assert_eq!(GetTrustedDocumentQuery::NAME, "GetTrustedDocumentQuery");
}

#[tokio::test]
async fn a_stored_document_is_read_and_an_unknown_hash_is_none() {
    let stored = trusted_document('a', "web-app", "{ a }");
    let handler = handler(FakeTrustedDocumentRepository::holding(vec![stored.clone()]));

    let found = handler
        .handle(GetTrustedDocumentQuery { hash: hash('a') })
        .await
        .unwrap();
    let missing = handler
        .handle(GetTrustedDocumentQuery { hash: hash('b') })
        .await
        .unwrap();

    assert_eq!(found, Some(stored.parts().clone()));
    assert_eq!(missing, None);
}

#[tokio::test]
async fn a_storage_failure_is_a_storage_error() {
    let outcome = handler(FakeTrustedDocumentRepository::failing())
        .handle(GetTrustedDocumentQuery { hash: hash('a') })
        .await;

    assert!(matches!(outcome, Err(IamError::Storage(_))));
}
