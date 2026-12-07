use std::sync::Arc;

use iam_domain::{DocumentHash, TrustedDocumentRepository};
use rstest::rstest;
use shared_domain::{Query as _, QueryHandler as _};
use test_support::trusted_document::{FakeTrustedDocumentRepository, trusted_document};

use super::{ListTrustedDocumentsQuery, ListTrustedDocumentsQueryHandler, MAX_PAGE_SIZE};
use crate::error::IamError;

fn hash(fill: char) -> DocumentHash {
    DocumentHash::new(&fill.to_string().repeat(64)).unwrap()
}

fn handler(repository: FakeTrustedDocumentRepository) -> ListTrustedDocumentsQueryHandler {
    let documents: Arc<dyn TrustedDocumentRepository> = Arc::new(repository);
    ListTrustedDocumentsQueryHandler::new(documents)
}

fn held(fills: &str) -> FakeTrustedDocumentRepository {
    FakeTrustedDocumentRepository::holding(
        fills
            .chars()
            .map(|fill| trusted_document(fill, "web-app", "{ a }"))
            .collect(),
    )
}

fn hashes(page: &super::TrustedDocumentPage) -> Vec<DocumentHash> {
    page.documents
        .iter()
        .map(|document| document.hash.clone())
        .collect()
}

#[test]
fn the_query_is_named_after_its_type() {
    assert_eq!(ListTrustedDocumentsQuery::NAME, "ListTrustedDocumentsQuery");
}

#[tokio::test]
async fn a_full_page_names_the_cursor_of_the_next_page() {
    let handler = handler(held("cab"));

    let first = handler
        .handle(ListTrustedDocumentsQuery {
            limit: 2,
            after: None,
        })
        .await
        .unwrap();
    let last = handler
        .handle(ListTrustedDocumentsQuery {
            limit: 2,
            after: first.next_after.clone(),
        })
        .await
        .unwrap();

    assert_eq!(hashes(&first), vec![hash('a'), hash('b')]);
    assert_eq!(first.next_after, Some(hash('b')));
    assert_eq!(hashes(&last), vec![hash('c')]);
    assert_eq!(last.next_after, None);
}

#[rstest]
#[case::zero_is_one(0, 1)]
#[case::above_the_maximum_is_the_maximum(MAX_PAGE_SIZE + 1, 3)]
#[tokio::test]
async fn the_limit_is_brought_into_range(#[case] limit: u32, #[case] expected: usize) {
    let page = handler(held("abc"))
        .handle(ListTrustedDocumentsQuery { limit, after: None })
        .await
        .unwrap();

    assert_eq!(page.documents.len(), expected);
}

#[tokio::test]
async fn a_storage_failure_is_a_storage_error() {
    let outcome = handler(FakeTrustedDocumentRepository::failing())
        .handle(ListTrustedDocumentsQuery {
            limit: 1,
            after: None,
        })
        .await;

    assert!(matches!(outcome, Err(IamError::Storage(_))));
}

#[tokio::test]
async fn a_page_that_ends_exactly_at_the_last_document_names_no_next_cursor() {
    let page = handler(held("ab"))
        .handle(ListTrustedDocumentsQuery {
            limit: 2,
            after: None,
        })
        .await
        .unwrap();

    assert_eq!(hashes(&page), vec![hash('a'), hash('b')]);
    assert_eq!(page.next_after, None);
}
