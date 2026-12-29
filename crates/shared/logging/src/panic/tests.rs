use super::{FORMATTED, message};

#[test]
fn a_text_of_the_code_is_kept_and_scrubbed() {
    assert_eq!(message(&"the lock is poisoned"), "the lock is poisoned");
    assert_eq!(message(&"mail john@example.com"), "mail [REDACTED]");
}

#[test]
fn a_text_with_values_is_cut_to_its_known_start() {
    let index = "index out of bounds: the len is 3 but the index is 9".to_owned();

    assert_eq!(message(&index), "index out of bounds");
    assert_eq!(message(&"no user John".to_owned()), FORMATTED);
}
