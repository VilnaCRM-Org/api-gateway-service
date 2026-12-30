use super::*;

#[test]
fn every_standard_method_keeps_its_name() {
    for name in [
        "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "CONNECT", "TRACE",
    ] {
        assert_eq!(method_name(&name.parse().unwrap()), name);
    }
}

#[test]
fn a_word_that_a_client_invents_is_not_repeated() {
    for name in ["Zephyrine", "get", "QUERY"] {
        assert_eq!(method_name(&name.parse().unwrap()), "_OTHER");
    }
}
