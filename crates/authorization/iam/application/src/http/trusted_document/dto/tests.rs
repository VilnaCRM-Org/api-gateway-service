use iam_domain::DocumentHash;
use validator::Validate as _;

use super::{
    ListTrustedDocumentsParams, RemovedTrustedDocumentResponse, TrustedDocumentPageResponse,
    TrustedDocumentResponse, parse_hash,
};
use crate::error::IamError;
use crate::query::list_trusted_documents::TrustedDocumentPage;
use crate::trusted_document_fixtures::{HASH, stored};

#[test]
fn a_hash_parses_and_a_malformed_one_is_a_violation_of_its_property() {
    assert_eq!(parse_hash(HASH, "hash").unwrap().as_str(), HASH);
    let Err(IamError::Invalid(violations)) = parse_hash("ABC", "after") else {
        panic!("a violation");
    };
    assert_eq!(violations[0].property_path, "after");
    assert_eq!(violations[0].code, "format");
}

#[test]
fn the_default_parameters_ask_for_the_first_page_of_thirty() {
    let query = ListTrustedDocumentsParams::default().into_query().unwrap();

    assert_eq!(query.limit, 30);
    assert_eq!(query.after, None);
    assert!(ListTrustedDocumentsParams::default().validate().is_ok());
    assert!(
        ListTrustedDocumentsParams {
            limit: 101,
            after: None
        }
        .validate()
        .is_err()
    );
}

#[test]
fn a_last_page_has_no_cursor_and_a_removal_names_its_hash() {
    let page = TrustedDocumentPageResponse::from(TrustedDocumentPage {
        documents: vec![stored()],
        next_after: None,
    });

    assert_eq!(page.items, vec![TrustedDocumentResponse::from(stored())]);
    assert_eq!(page.next_cursor, None);
    assert_eq!(
        serde_json::to_value(&page).unwrap()["nextCursor"],
        serde_json::Value::Null
    );
    assert_eq!(
        RemovedTrustedDocumentResponse::from(&DocumentHash::new(HASH).unwrap()).hash,
        HASH
    );
}
