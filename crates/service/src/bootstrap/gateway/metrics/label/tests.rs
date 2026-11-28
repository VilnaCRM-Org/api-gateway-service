use rstest::rstest;

use super::{REJECTED, safe};

#[rstest]
#[case::reason("scope_missing")]
#[case::zone("eu-central-1a")]
#[case::digest("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")]
#[case::single("a")]
fn a_short_word_is_kept(#[case] raw: &str) {
    assert_eq!(safe(raw), raw);
}

#[rstest]
#[case::empty("")]
#[case::path("/api/users/42")]
#[case::host("user-service.vilnacrm.svc")]
#[case::ipv4("10.0.12.7")]
#[case::ipv6("fe80::1")]
#[case::cookie("session=abc123")]
#[case::bearer("Bearer abc")]
#[case::jwt("header.payload.signature")]
#[case::document("{ users { id } }")]
#[case::subject("3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a")]
#[case::subject_upper("3D9B7C1E-5A2F-4E8D-B6C0-9F1E2D3C4B5A")]
#[case::newline("a\nb")]
#[case::quote("a\"b")]
#[case::non_ascii("zone-\u{e9}")]
fn anything_else_is_rejected(#[case] raw: &str) {
    assert_eq!(safe(raw), REJECTED);
}

#[test]
fn the_longest_word_is_kept_and_one_more_byte_is_not() {
    assert_eq!(safe(&"a".repeat(64)).len(), 64);
    assert_eq!(safe(&"a".repeat(65)), REJECTED);
}

#[test]
fn a_word_with_the_groups_of_a_uuid_but_not_hexadecimal_is_a_word() {
    let word = "zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz";
    assert_eq!(safe(word), word);
}
