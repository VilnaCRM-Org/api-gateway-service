use std::time::{Duration, SystemTime};

use iam_domain::{ActorRef, RepositoryError, SystemComponent};
use sqlx::types::time::OffsetDateTime;

use super::{TrustedDocumentRow, restore};

const HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn row() -> TrustedDocumentRow {
    TrustedDocumentRow {
        hash: HASH.to_owned(),
        client_name: "web-app".to_owned(),
        document: String::new(),
        created_by: "system:startup".to_owned(),
        created_at: OffsetDateTime::from(at(10)),
    }
}

fn unusable_message(stored: &TrustedDocumentRow) -> String {
    let error = restore(stored).unwrap_err();
    assert!(
        matches!(&error, RepositoryError::Unavailable(_)),
        "{error:?}"
    );
    std::error::Error::source(&error).unwrap().to_string()
}

#[test]
fn a_stored_row_is_rebuilt_into_its_trusted_document() {
    let document = restore(&row()).unwrap();

    let parts = document.parts();
    assert_eq!(parts.hash.as_str(), HASH);
    assert_eq!(parts.client_name.as_str(), "web-app");
    assert_eq!(parts.document, "");
    assert_eq!(parts.created_by, ActorRef::System(SystemComponent::Startup));
    assert_eq!(parts.created_at, at(10));
}

#[test]
fn a_stored_hash_or_client_name_that_breaks_its_invariant_is_unusable_data() {
    let hash = TrustedDocumentRow {
        hash: HASH.to_uppercase(),
        ..row()
    };
    let client_name = TrustedDocumentRow {
        client_name: "Web".to_owned(),
        ..row()
    };

    assert_eq!(
        unusable_message(&hash),
        "a stored trusted document is invalid"
    );
    assert_eq!(
        unusable_message(&client_name),
        "a stored trusted document is invalid"
    );
}

#[test]
fn a_stored_creator_that_is_not_an_actor_is_unusable_data() {
    let stored = TrustedDocumentRow {
        created_by: "nobody".to_owned(),
        ..row()
    };

    assert_eq!(
        unusable_message(&stored),
        "a stored trusted document creator is invalid"
    );
}
