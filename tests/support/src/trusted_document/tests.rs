use iam_domain::{
    DocumentHash, RepositoryError, TrustedDocumentPageQuery, TrustedDocumentRepository as _,
};

use super::{FakeTrustedDocumentRepository, trusted_document};
use crate::block_on;

fn hash(fill: char) -> DocumentHash {
    DocumentHash::new(&fill.to_string().repeat(64)).unwrap()
}

fn held() -> FakeTrustedDocumentRepository {
    FakeTrustedDocumentRepository::holding(vec![
        trusted_document('c', "web-app", "{ c }"),
        trusted_document('a', "web-app", "{ a }"),
        trusted_document('b', "ios-app", "{ b }"),
    ])
}

#[test]
fn the_fixture_builds_a_document_with_the_repeated_hash() {
    let document = trusted_document('f', "web-app", "{ f }");

    assert_eq!(document.parts().hash, hash('f'));
    assert_eq!(document.parts().client_name.as_str(), "web-app");
    assert_eq!(document.parts().document, "{ f }");
}

#[test]
fn a_held_document_is_found_by_its_hash() {
    let repository = held();

    let found = block_on(repository.find(&hash('b'))).unwrap().unwrap();

    assert_eq!(found.parts().document, "{ b }");
    assert_eq!(block_on(repository.find(&hash('d'))).unwrap(), None);
    assert_eq!(
        block_on(FakeTrustedDocumentRepository::default().find(&hash('a'))).unwrap(),
        None
    );
}

#[test]
fn pages_follow_the_order_of_the_hashes() {
    let repository = held();

    let first = block_on(repository.find_page(&TrustedDocumentPageQuery {
        limit: 2,
        after: None,
    }))
    .unwrap();
    let rest = block_on(repository.find_page(&TrustedDocumentPageQuery {
        limit: 2,
        after: Some(hash('b')),
    }))
    .unwrap();

    let hashes = |page: &[iam_domain::TrustedDocument]| {
        page.iter()
            .map(|document| document.parts().hash.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(hashes(&first), vec![hash('a'), hash('b')]);
    assert_eq!(hashes(&rest), vec![hash('c')]);
}

#[test]
fn the_count_is_the_number_held_unless_it_was_fixed() {
    assert_eq!(block_on(held().count()).unwrap(), 3);
    assert_eq!(
        block_on(FakeTrustedDocumentRepository::new().count()).unwrap(),
        0
    );
    assert_eq!(block_on(held().counting(10_000).count()).unwrap(), 10_000);
}

#[test]
fn a_failing_repository_is_unavailable() {
    let repository = FakeTrustedDocumentRepository::failing();
    let page = TrustedDocumentPageQuery {
        limit: 1,
        after: None,
    };

    assert!(matches!(
        block_on(repository.find(&hash('a'))),
        Err(RepositoryError::Unavailable(_))
    ));
    assert!(matches!(
        block_on(repository.find_page(&page)),
        Err(RepositoryError::Unavailable(_))
    ));
    assert!(matches!(
        block_on(repository.count()),
        Err(RepositoryError::Unavailable(_))
    ));
}
