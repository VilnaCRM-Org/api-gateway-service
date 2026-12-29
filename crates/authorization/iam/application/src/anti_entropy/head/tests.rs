use rstest::rstest;

use super::loggable;

#[rstest]
#[case::session("revocation/session/7f3a", "revocation/session/")]
#[case::role("role/7f3a", "role/7f3a")]
fn a_key_in_the_log_never_names_a_session(#[case] key: &str, #[case] logged: &str) {
    assert_eq!(loggable(key), logged);
}
