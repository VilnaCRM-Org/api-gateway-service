use iam_domain::WriteMode;

use super::{record, record_default, requested, scoped};

#[test]
fn outside_a_scope_nothing_is_recorded() {
    record(Some(WriteMode::Propagated));
    record_default(WriteMode::Propagated);

    assert_eq!(requested(), None);
}

#[tokio::test]
async fn a_recorded_mode_is_read_back_inside_the_scope() {
    let seen = scoped(async {
        record(Some(WriteMode::Propagated));
        requested()
    })
    .await;

    assert_eq!(seen, Some(WriteMode::Propagated));
}

#[tokio::test]
async fn a_default_yields_to_the_mode_the_request_named() {
    let named = scoped(async {
        record(Some(WriteMode::Published));
        record_default(WriteMode::Propagated);
        requested()
    })
    .await;
    let defaulted = scoped(async {
        record(None);
        record_default(WriteMode::Propagated);
        requested()
    })
    .await;

    assert_eq!(named, Some(WriteMode::Published));
    assert_eq!(defaulted, Some(WriteMode::Propagated));
}

#[tokio::test]
async fn naming_no_mode_clears_the_mode_of_an_earlier_operation() {
    let seen = scoped(async {
        record(Some(WriteMode::Propagated));
        record(None);
        requested()
    })
    .await;

    assert_eq!(seen, None);
}
