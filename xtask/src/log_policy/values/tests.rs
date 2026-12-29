use rstest::rstest;

use super::*;

#[rstest]
#[case("e")]
#[case("err")]
#[case("error")]
#[case("cause")]
#[case("io_error")]
#[case("tls_err")]
#[case("root_cause")]
fn the_names_of_an_error_are_known(#[case] name: &str) {
    assert!(names_an_error(name));
}

#[rstest]
#[case("errors")]
#[case("ear")]
#[case("because")]
#[case("event")]
fn other_names_are_no_error(#[case] name: &str) {
    assert!(!names_an_error(name));
}

#[rstest]
#[case("email")]
#[case("owner_email")]
#[case("email_of_owner")]
#[case("token")]
#[case("access_token")]
#[case("session_id")]
#[case("old_session_id")]
#[case("session_id_text")]
#[case("user_agent")]
#[case("kubernetes_secrets")]
#[case("counted_token")]
fn the_names_of_personal_data_are_known(#[case] name: &str) {
    assert!(names_personal_data(name));
}

#[rstest]
#[case("tokens")]
#[case("tokenizer")]
#[case("session_ids")]
#[case("possession_id")]
#[case("session")]
#[case("token_count")]
#[case("token_file")]
#[case("secret_kind")]
#[case("target_service")]
fn other_names_are_no_personal_data(#[case] name: &str) {
    assert!(!names_personal_data(name));
}
