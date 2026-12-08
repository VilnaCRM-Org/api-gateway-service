use std::time::{Duration, SystemTime};

use rstest::rstest;
use shared_domain::Uuid;

use super::{ClientName, DocumentHash, TrustedDocument, TrustedDocumentDraft};
use crate::error::InvalidTrustedDocument;
use crate::port::content_hasher::ContentHasher;
use crate::value_object::actor_ref::ActorRef;
use crate::value_object::content_hash::ContentHash;

/// A hasher whose 32 bytes all repeat the first byte of the content (zero for empty content), so
/// a test can name the hash of a document without sha256.
#[derive(Debug)]
struct FirstByteHasher;

impl ContentHasher for FirstByteHasher {
    fn hash(&self, content: &[u8]) -> ContentHash {
        ContentHash::new(&[content.first().copied().unwrap_or_default(); 32]).unwrap()
    }
}

/// The hash that [`FirstByteHasher`] gives a document starting with `first`.
fn hash_of(first: u8) -> String {
    format!("{first:02x}").repeat(32)
}

const QUERY: &str = "query Me { me { id } }";

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn admin() -> ActorRef {
    ActorRef::User(Uuid::parse("0193a4b2-7c1d-7e00-8000-000000000001").unwrap())
}

fn register(
    hash: &str,
    client_name: &str,
    document: &str,
) -> Result<TrustedDocument, InvalidTrustedDocument> {
    TrustedDocument::register(
        TrustedDocumentDraft {
            hash,
            client_name,
            document: document.to_owned(),
        },
        admin(),
        at(10),
        &FirstByteHasher,
    )
}

#[rstest]
#[case("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")]
#[case(&"0".repeat(64))]
#[case(&"f".repeat(64))]
fn a_hash_of_64_lower_case_hexadecimal_characters_is_kept(#[case] value: &str) {
    let hash = DocumentHash::new(value).unwrap();

    assert_eq!(hash.as_str(), value);
    assert_eq!(hash.to_string(), value);
}

#[rstest]
#[case("")]
#[case(&"a".repeat(63))]
#[case(&"a".repeat(65))]
#[case(&"A".repeat(64))]
#[case(&"g".repeat(64))]
#[case(&format!("{} ", "a".repeat(63)))]
#[case(&"é".repeat(32))]
fn a_hash_that_is_not_64_lower_case_hexadecimal_characters_is_refused(#[case] value: &str) {
    assert_eq!(
        DocumentHash::new(value),
        Err(InvalidTrustedDocument::HashFormat)
    );
}

#[test]
fn a_content_hash_becomes_its_lower_case_hexadecimal_form() {
    let mut bytes = [0xab; 32];
    bytes[0] = 0x01;

    let hash = DocumentHash::from(ContentHash::new(&bytes).unwrap());

    assert_eq!(hash.as_str(), format!("01{}", "ab".repeat(31)));
    assert_eq!(DocumentHash::new(hash.as_str()), Ok(hash));
}

#[rstest]
#[case("a")]
#[case("web-app")]
#[case("ios-2")]
#[case("-")]
#[case(&"z".repeat(64))]
fn a_client_name_of_1_to_64_allowed_characters_is_kept(#[case] value: &str) {
    let name = ClientName::new(value).unwrap();

    assert_eq!(name.as_str(), value);
    assert_eq!(name.to_string(), value);
}

#[rstest]
#[case("", InvalidTrustedDocument::ClientNameLength)]
#[case(&"z".repeat(65), InvalidTrustedDocument::ClientNameLength)]
#[case(&"é".repeat(65), InvalidTrustedDocument::ClientNameLength)]
#[case("Web", InvalidTrustedDocument::ClientNamePattern)]
#[case("web_app", InvalidTrustedDocument::ClientNamePattern)]
#[case("web app", InvalidTrustedDocument::ClientNamePattern)]
#[case("wéb", InvalidTrustedDocument::ClientNamePattern)]
fn a_client_name_outside_the_pattern_is_refused(
    #[case] value: &str,
    #[case] expected: InvalidTrustedDocument,
) {
    assert_eq!(ClientName::new(value), Err(expected));
    assert_eq!(expected.property_path(), "clientName");
}

#[test]
fn a_registered_document_holds_its_hash_client_document_creator_and_time() {
    let document = register(&hash_of(b'q'), "web-app", QUERY).unwrap();

    let parts = document.parts();
    assert_eq!(parts.hash.as_str(), hash_of(b'q'));
    assert_eq!(parts.client_name.as_str(), "web-app");
    assert_eq!(parts.document, QUERY);
    assert_eq!(parts.created_by, admin());
    assert_eq!(parts.created_at, at(10));
    assert_eq!(TrustedDocument::restore(parts.clone()), document);
}

#[rstest]
#[case(&"Q".repeat(64), "web-app", InvalidTrustedDocument::HashFormat, "hash")]
#[case(&hash_of(b'q'), "Web", InvalidTrustedDocument::ClientNamePattern, "clientName")]
#[case(&hash_of(b'q'), "", InvalidTrustedDocument::ClientNameLength, "clientName")]
fn an_invalid_field_is_refused_naming_the_field(
    #[case] hash: &str,
    #[case] client_name: &str,
    #[case] expected: InvalidTrustedDocument,
    #[case] property: &str,
) {
    let error = register(hash, client_name, QUERY).unwrap_err();

    assert_eq!(error, expected);
    assert_eq!(error.property_path(), property);
}

#[test]
fn a_document_of_at_most_64_kib_is_kept_and_a_larger_one_is_refused_naming_the_document() {
    let largest = format!("q{}", " ".repeat(TrustedDocument::MAX_DOCUMENT_BYTES - 1));
    let larger = format!("{largest} ");

    let kept = register(&hash_of(b'q'), "web-app", &largest).unwrap();
    let error = register(&hash_of(b'q'), "web-app", &larger).unwrap_err();

    assert_eq!(kept.parts().document.len(), 65_536);
    assert_eq!(error, InvalidTrustedDocument::DocumentLength);
    assert_eq!(error.property_path(), "document");
}

#[test]
fn a_hash_that_is_not_the_hash_of_the_document_is_refused_as_hash_mismatch() {
    let error = register(&hash_of(b'm'), "web-app", QUERY).unwrap_err();

    assert_eq!(error, InvalidTrustedDocument::HashMismatch);
    assert_eq!(error.code(), "hash_mismatch");
    assert_eq!(error.property_path(), "hash");
}

proptest::proptest! {
    #[test]
    fn a_hash_is_valid_exactly_when_it_is_64_lower_case_hexadecimal_characters(
        value in "[0-9a-fA-G]{63,65}",
    ) {
        let valid = value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));

        proptest::prop_assert_eq!(DocumentHash::new(&value).is_ok(), valid);
    }

    #[test]
    fn a_client_name_is_valid_exactly_when_it_has_1_to_64_allowed_characters(
        value in "[a-z0-9_A-]{0,66}",
    ) {
        let valid = (1..=64).contains(&value.len())
            && value.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'));

        proptest::prop_assert_eq!(ClientName::new(&value).is_ok(), valid);
    }
}
