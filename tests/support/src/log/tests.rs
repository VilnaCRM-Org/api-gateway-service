use tracing::Level;

use super::LogRecorder;

#[test]
fn records_level_message_and_fields_of_an_event() {
    let (recorder, _guard) = LogRecorder::install();
    let id = 42;

    tracing::error!(event_id = %id, "event publication failed");

    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].level, Level::ERROR);
    assert_eq!(lines[0].message, "event publication failed");
    assert_eq!(lines[0].field("event_id"), Some("42"));
    assert_eq!(lines[0].field("missing"), None);
    assert!(lines[0].target.contains("test_support"));
}

#[test]
fn records_string_and_debug_fields_in_declaration_order() {
    let (recorder, _guard) = LogRecorder::install();

    tracing::warn!(name = "plain", count = 3, flag = ?Some(true), "several");

    let lines = recorder.lines();
    assert_eq!(lines[0].level, Level::WARN);
    assert_eq!(
        lines[0].fields,
        [
            ("name".to_owned(), "plain".to_owned()),
            ("count".to_owned(), "3".to_owned()),
            ("flag".to_owned(), "Some(true)".to_owned()),
        ]
    );
}

#[test]
fn an_event_without_a_message_has_an_empty_message() {
    let (recorder, _guard) = LogRecorder::install();

    tracing::info!(only = 1);

    assert_eq!(recorder.lines()[0].message, "");
}

#[test]
fn an_entry_renders_the_level_the_message_and_the_fields() {
    let (recorder, _guard) = LogRecorder::install();

    tracing::warn!(task = "relay", failures = 3, "given up");
    tracing::info!(target: "metrics", metric = "batches", "counted");
    tracing::debug!(target: "metrics", metric = "batches");

    assert_eq!(
        recorder.entries(),
        [
            "WARN given up task=relay failures=3",
            "INFO metrics counted metric=batches",
            "DEBUG metrics metric=batches",
        ]
    );
}

#[test]
fn a_failure_is_an_entry_that_names_its_operation() {
    let (recorder, _guard) = LogRecorder::install();

    tracing::info!(metric = "lag", seconds = 1, "applied");
    tracing::warn!(
        operation = "events.poll",
        dependency = "message_broker",
        "no answer"
    );

    assert_eq!(
        recorder.failures(),
        ["WARN no answer operation=events.poll dependency=message_broker"]
    );
    assert_eq!(recorder.only_failure(), recorder.failures()[0]);
}

#[test]
#[should_panic(expected = "[\"WARN first operation=a\", \"WARN second operation=b\"]")]
fn two_failures_are_not_the_only_one() {
    let (recorder, _guard) = LogRecorder::install();

    tracing::warn!(operation = "a", "first");
    tracing::warn!(operation = "b", "second");

    let _failure = recorder.only_failure();
}

#[test]
fn events_are_recorded_in_order() {
    let (recorder, _guard) = LogRecorder::install();

    tracing::info!("first");
    tracing::debug!("second");

    let messages: Vec<String> = recorder
        .lines()
        .into_iter()
        .map(|line| line.message)
        .collect();
    assert_eq!(messages, ["first", "second"]);
}

#[test]
fn events_of_other_threads_are_not_recorded() {
    let (recorder, _guard) = LogRecorder::install();

    std::thread::spawn(|| tracing::error!("elsewhere"))
        .join()
        .unwrap();

    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn spans_and_their_bookkeeping_are_accepted() {
    let (recorder, _guard) = LogRecorder::install();

    let span = tracing::info_span!("work", id = 1);
    let other = tracing::info_span!("more");
    span.record("id", 2);
    other.follows_from(&span);
    {
        let _entered = span.enter();
        tracing::info!("inside");
    }

    assert_eq!(recorder.lines().len(), 1);
}

#[test]
fn nothing_is_recorded_after_the_guard_is_dropped() {
    let (recorder, guard) = LogRecorder::install();
    drop(guard);

    tracing::error!("unseen");

    assert_eq!(recorder.lines().len(), 0);
}
