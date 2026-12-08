use super::InvalidTrustedDocument;

#[test]
fn every_violation_names_its_property_and_code() {
    let violations = [
        InvalidTrustedDocument::HashFormat,
        InvalidTrustedDocument::ClientNameLength,
        InvalidTrustedDocument::ClientNamePattern,
        InvalidTrustedDocument::DocumentLength,
        InvalidTrustedDocument::HashMismatch,
    ];

    assert_eq!(
        violations.map(InvalidTrustedDocument::property_path),
        ["hash", "clientName", "clientName", "document", "hash"]
    );
    assert_eq!(
        violations.map(InvalidTrustedDocument::code),
        ["format", "length", "format", "length", "hash_mismatch"]
    );
    assert_eq!(
        InvalidTrustedDocument::HashMismatch.to_string(),
        "This value must be the sha256 of the document."
    );
}
