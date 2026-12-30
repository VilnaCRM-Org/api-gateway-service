use iam_domain::RepositoryError;
use test_support::log::LogRecorder;
use tracing::Level;

use super::session_guard::SessionRefusal;
use super::{halves, log_lease_lost, log_lease_taken, log_refused, report_release};

#[test]
fn a_small_key_is_all_in_the_low_half() {
    assert_eq!(halves(7_005), (0, 7_005));
}

#[test]
fn a_key_above_32_bits_splits_into_its_high_and_low_halves() {
    assert_eq!(halves((3_i64 << 32) | 9), (3, 9));
}

#[test]
fn a_negative_key_shows_its_unsigned_halves() {
    assert_eq!(halves(-1), (4_294_967_295, 4_294_967_295));
}

#[test]
fn a_lease_connection_that_did_not_close_cleanly_is_logged_as_a_warning() {
    let (recorder, _guard) = LogRecorder::install();
    let failure = RepositoryError::Unavailable(Box::new(std::io::Error::other("reset")));

    report_release(Err(failure));

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::WARN);
    assert_eq!(
        lines[0].message,
        "the singleton lease connection did not close cleanly"
    );
    assert_eq!(
        lines[0].field("error"),
        Some("the repository is unavailable: reset")
    );
}

#[test]
fn a_clean_release_logs_nothing() {
    let (recorder, _guard) = LogRecorder::install();

    report_release(Ok(()));

    assert_eq!(recorder.lines(), Vec::new());
}

#[test]
fn taking_the_lease_is_logged_with_its_key() {
    let (recorder, _guard) = LogRecorder::install();

    log_lease_taken(7_202);

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::INFO);
    assert_eq!(lines[0].message, "this replica took the singleton lease");
    assert_eq!(lines[0].field("lease_key"), Some("7202"));
}

#[test]
fn losing_the_lease_is_logged_as_a_warning_with_its_key() {
    let (recorder, _guard) = LogRecorder::install();

    log_lease_lost(7_202);

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::WARN);
    assert_eq!(lines[0].message, "this replica lost the singleton lease");
    assert_eq!(lines[0].field("lease_key"), Some("7202"));
}

#[test]
fn a_refused_session_is_an_error_with_the_key_and_the_reason() {
    let (recorder, _guard) = LogRecorder::install();

    log_refused(42, &SessionRefusal::Changed);

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::ERROR);
    assert_eq!(
        lines[0].message,
        "this replica does not take the singleton lease: it needs a direct database session"
    );
    assert_eq!(lines[0].field("lease_key"), Some("42"));
    assert_eq!(
        lines[0].field("error"),
        Some(SessionRefusal::Changed.to_string().as_str())
    );
}
