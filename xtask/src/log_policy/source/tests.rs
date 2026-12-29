use rstest::rstest;

use super::*;

fn found(text: &str, loses_causes: bool) -> Vec<(usize, Rule, String)> {
    check(text, &["count".to_owned()].into(), loses_causes)
        .unwrap()
        .into_iter()
        .map(|finding| (finding.line, finding.rule, finding.subject))
        .collect()
}

#[test]
fn a_statement_is_found_at_any_depth_with_its_line() {
    let text = r#"
fn work() {
    tokio::select! {
        x = next() => {
            tracing::info!(user, "x");
        }
    }
}
"#;

    assert_eq!(
        found(text, false),
        [(5, Rule::UnknownField, "user".to_owned())]
    );
}

#[test]
fn findings_are_in_the_order_of_the_lines() {
    let text = "fn a() {\nspan.record(\"user\", 1);\ninfo!(name);\n}\n";

    assert_eq!(
        found(text, false),
        [
            (2, Rule::UnknownField, "user".to_owned()),
            (3, Rule::UnknownField, "name".to_owned())
        ]
    );
}

#[rstest]
#[case::module("#[cfg(test)]\nmod tests { fn a() { info!(user); } }")]
#[case::function("#[test]\nfn a() { info!(user); }")]
#[case::elsewhere("#[cfg(test)]\nmod tests;")]
#[case::other_macro("fn a() { println!(user); }")]
#[case::no_macro("fn a() { info != (user); info.a(user) }")]
#[case::known_record("fn a() { span.record(\"count\", 1); }")]
#[case::other_record(
    "fn a() { histogram.record(3); store.save(\"user\", 1); all.record(name, 1); }"
)]
#[case::free_record("fn a() { x = record(\"user\", 1); }")]
#[case::skipping_instrument("#[instrument(skip_all, fields(count))]\nfn a() {}")]
#[case::other_attribute("#[instrumented]\nfn a() {}")]
#[case::no_attribute("fn a() { [instrument] }")]
fn what_is_no_log_statement_of_production_is_left_alone(#[case] text: &str) {
    assert_eq!(found(text, true), []);
}

#[test]
fn code_after_a_test_item_is_checked() {
    let text = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\nmod more {}\nfn a() { info!(user); }";

    assert_eq!(
        found(text, false),
        [(5, Rule::UnknownField, "user".to_owned())]
    );
}

#[rstest]
#[case("#[instrument]\nfn a(password: String) {}")]
#[case("#[tracing::instrument(fields(count))]\nfn a(password: String) {}")]
#[case("#[instrument(skip_all, ret)]\nfn a() -> User {}")]
#[case("#[instrument(skip_all, err)]\nfn a() {}")]
#[case("#[instrument(skip_all, err(Debug))]\nfn a() {}")]
#[case("#[cfg_attr(feature, tracing::instrument(level = 1, skip_all, ret))]\nfn a() {}")]
fn instrument_that_logs_arguments_or_results_is_refused(#[case] text: &str) {
    assert_eq!(
        found(text, false),
        [(1, Rule::Instrument, "instrument".to_owned())]
    );
}

#[test]
fn the_fields_of_instrument_are_judged_like_those_of_a_span() {
    let text = "#[instrument(skip_all, fields(user, count = ?all, message = told))]\nfn a() {}";

    assert_eq!(
        found(text, false),
        [
            (1, Rule::DebugValue, "count".to_owned()),
            (1, Rule::UnknownField, "message".to_owned()),
            (1, Rule::UnknownField, "user".to_owned()),
            (1, Rule::MessageValue, "message".to_owned())
        ]
    );
}

#[rstest]
#[case::plain("use tracing::info as note;", "info")]
#[case::in_a_list("use tracing::{Span, warn as note};", "warn")]
#[case::span("use tracing::{self, field::{self}, info_span as note};", "info_span")]
#[case::attribute("use tracing::instrument as record;", "instrument")]
#[case::failure("use shared_logging::log_failure as failed;", "log_failure")]
fn a_log_macro_keeps_its_name(#[case] text: &str, #[case] name: &str) {
    assert_eq!(found(text, false), [(1, Rule::Renamed, name.to_owned())]);
}

#[rstest]
#[case::macros("use tracing::{info, warn};")]
#[case::other_name("use tracing::Span as Work;")]
#[case::later("use tracing::info; let x = info as u8;")]
#[case::open_end("use tracing::info")]
fn any_other_import_is_left_alone(#[case] text: &str) {
    assert_eq!(found(text, false), []);
}

#[test]
fn a_macro_that_hands_its_tokens_to_a_log_macro_is_refused() {
    let text = "macro_rules! note { ($($t:tt)*) => { tracing::info!($($t)*) } }";

    assert_ne!(found(text, false), []);
}

#[test]
fn a_message_is_followed_to_its_text() {
    let text = r#"
fn fixed() {
    let message = "ready";
    if late { info!("{message}"); }
}
fn told(message: &str) {
    info!("{message}");
}
fn made() {
    let message = format!("for {name}");
    log_failure!(WARN, failure, message);
}
"#;

    assert_eq!(
        found(text, false),
        [
            (7, Rule::MessageValue, "message".to_owned()),
            (11, Rule::MessageValue, "log_failure".to_owned())
        ]
    );
}

#[test]
fn a_recorded_error_is_refused() {
    let text = "fn a() { span.record(\"count\", field::display(&error)); }";

    assert_eq!(
        found(text, false),
        [(1, Rule::RawError, "count".to_owned())]
    );
}

#[test]
fn a_readable_secret_needs_a_wrapper_or_a_reason() {
    let text = "#[derive(Debug)]\nstruct A {\n    token: String,\n    // log-policy: the name of a Secret, no value\n    secret: String,\n}";

    assert_eq!(
        found(text, false),
        [(3, Rule::ReadableSecret, "token".to_owned())]
    );
}

#[test]
fn a_dropped_cause_counts_only_where_dependencies_are_called() {
    let text = "async fn a() {\n    load().await.ok()\n}";

    assert_eq!(found(text, false), []);
    assert_eq!(found(text, true), [(2, Rule::LostCause, "ok".to_owned())]);
}

#[rstest]
#[case::above("fn a() {\n    // log-policy: the caller asks again\n    load().await.ok();\n}")]
#[case::above_the_chain(
    "fn a() {\n    // log-policy: the caller asks again\n    let x = load()\n        .await\n        .ok();\n}"
)]
#[case::above_a_comment(
    "fn a() {\n    // log-policy: the caller asks again;\n    // it does;\n    load().await.ok();\n}"
)]
fn a_reason_above_the_statement_keeps_the_dropped_cause(#[case] text: &str) {
    assert_eq!(found(text, true), []);
}

#[rstest]
#[case::no_reason("fn a() {\n    // log-policy: fine\n    load().await.ok();\n}", 3)]
#[case::other_comment(
    "fn a() {\n    // the caller asks again and again\n    load().await.ok();\n}",
    3
)]
#[case::other_statement(
    "fn a() {\n    // log-policy: the caller asks again\n    one();\n    load().await.ok();\n}",
    4
)]
#[case::other_block(
    "fn a() {\n    // log-policy: the caller asks again\n    if x {\n    load().await.ok();\n}}",
    4
)]
#[case::end_of_a_block(
    "fn a() {\n    // log-policy: the caller asks again\n    if x { }\n    load().await.ok();\n}",
    4
)]
fn a_dropped_cause_without_a_reason_of_its_own_is_refused(#[case] text: &str, #[case] line: usize) {
    assert_eq!(
        found(text, true),
        [(line, Rule::LostCause, "ok".to_owned())]
    );
}

#[test]
fn an_arm_of_a_match_on_a_call_is_a_dropped_cause() {
    let text = "async fn a() {\n    match load().await {\n        Ok(Err(_x)) => 1,\n        Err(_y) => { Err(_z) }\n    }\n}";

    assert_eq!(
        found(text, true),
        [
            (3, Rule::LostCause, "Err".to_owned()),
            (4, Rule::LostCause, "Err".to_owned())
        ]
    );
}

#[test]
fn text_that_is_no_rust_is_an_error() {
    assert!(check("fn a( {", &BTreeSet::new(), false).is_err());
}
