use rstest::rstest;

use super::*;

/// The names that the statements of the tests see.
fn names() -> Names {
    let source: TokenStream = r#"
        let message = "ready";
        let told = format!("for {name}");
        let text = error.to_string();
        let address = user.email.clone();
    "#
    .parse()
    .unwrap();
    let tokens: Vec<_> = source.into_iter().collect();
    let mut names = Names::default();
    names.open();
    for index in 0..tokens.len() {
        names.learn(&tokens, index);
    }
    names
}

/// The rules that the source of one macro call breaks, with what each is about.
fn broken(source: &str) -> Vec<(Rule, String)> {
    let tokens: TokenStream = source.parse().unwrap();
    let mut tokens = tokens.into_iter();
    let name = tokens.next().unwrap().to_string();
    let Some(TokenTree::Group(group)) = tokens.nth(1) else {
        panic!("a macro call is expected: {source}");
    };
    let fields = ["count", "http.route", "event_id", "otel.kind", "message"]
        .map(str::to_owned)
        .into();
    let kind = Kind::of(&name).unwrap();
    let names = names();
    let context = Context {
        line: 7,
        fields: &fields,
        names: &names,
    };
    check((&name, kind), group.stream(), context)
        .into_iter()
        .map(|finding| {
            assert_eq!(finding.line, 7);
            (finding.rule, finding.subject)
        })
        .collect()
}

#[rstest]
#[case::text(r#"info!("ready")"#)]
#[case::fields(r#"info!(count = 3, http.route = %route, event_id, %count, "ready")"#)]
#[case::field_of_a_value(r#"info!(event_id = %event.event_id, "ready")"#)]
#[case::no_message("info!(count)")]
#[case::settings(r#"info!(target: "audit", parent: &span, name: "x", count, "ready")"#)]
#[case::braces(r#"info!(target: "audit", { count = 1, event_id }, "ready")"#)]
#[case::level(r#"event!(Level::INFO, count = 1, "ready")"#)]
#[case::long_level(r#"event!(tracing::Level::WARN, "ready")"#)]
#[case::quoted_name(r#"info!("otel.kind" = "serve", "ready")"#)]
#[case::constant(r#"info!("{READY} {{literally}}")"#)]
#[case::handed_message(r#"info!(count, "{message}")"#)]
#[case::handed_argument(r#"info!("{}", message)"#)]
#[case::short_message("info!(message, count)")]
#[case::message_field("info!(message = message, count)")]
#[case::message_display(r#"info!(message = %"ready", count)"#)]
#[case::constant_path(r#"info!("{}", texts::READY)"#)]
#[case::constant_argument(r#"info!("{}", READY_NOW)"#)]
#[case::span(r#"info_span!("http.request", count, http.route = Empty)"#)]
#[case::level_span(r#"span!(Level::ERROR, "work", count)"#)]
#[case::failure(r#"log_failure!(ERROR, failure, "it failed")"#)]
#[case::failure_with_fields(r#"log_failure!(WARN, failure, "it failed"; count, event_id = %id)"#)]
#[case::failure_inline(r#"log_failure!(WARN, of_kind("a", B, C), message)"#)]
#[case::failure_with_a_constant("log_failure!(WARN, failure, texts::LATE)")]
fn a_safe_statement_breaks_no_rule(#[case] source: &str) {
    assert_eq!(broken(source), []);
}

#[rstest]
#[case::debug_field(r#"info!(count = ?all, "x")"#, Rule::DebugValue, "count")]
#[case::short_debug(r#"info!(?count, "x")"#, Rule::DebugValue, "count")]
#[case::debug_call(r#"info!(count = field::debug(all), "x")"#, Rule::DebugValue, "count")]
#[case::error_field(r#"warn!(error = text, "x")"#, Rule::RawError, "error")]
#[case::short_error(r#"warn!(%error, "x")"#, Rule::RawError, "error")]
#[case::plain_error(r#"warn!(err, "x")"#, Rule::RawError, "err")]
#[case::cause(r#"warn!(cause = %why, "x")"#, Rule::RawError, "cause")]
#[case::hidden_error(r#"warn!(count = %error, "x")"#, Rule::RawError, "count")]
#[case::nested_error(r#"warn!(count = text(&error), "x")"#, Rule::RawError, "count")]
#[case::span_error(r#"info_span!("x", error = Empty)"#, Rule::RawError, "error")]
#[case::failure_field(
    r#"log_failure!(WARN, failure, "x"; error = %error)"#,
    Rule::RawError,
    "error"
)]
#[case::error_level(r#"error!(count, "x")"#, Rule::ErrorLevel, "error!")]
#[case::error_event(r#"event!(Level::ERROR, "x")"#, Rule::ErrorLevel, "event!")]
#[case::argument_in_parentheses(r#"info!("{}", (count))"#, Rule::MessageValue, "message")]
#[case::unknown(r#"info!(email = %address, "x")"#, Rule::UnknownField, "email")]
#[case::unknown_path(r#"info!(url.path = path, "x")"#, Rule::UnknownField, "url.path")]
#[case::unknown_short(r#"info!(user, "x")"#, Rule::UnknownField, "user")]
#[case::unknown_quoted(r#"info!("user name" = 1, "x")"#, Rule::UnknownField, "user name")]
#[case::unknown_in_braces(r#"info!({ user = 1 }, "x")"#, Rule::UnknownField, "user")]
#[case::unknown_in_a_span(r#"info_span!("x", user)"#, Rule::UnknownField, "user")]
#[case::value_in_the_message(r#"info!("for {name}")"#, Rule::MessageValue, "message")]
#[case::second_value(r#"info!("{READY} for {name}")"#, Rule::MessageValue, "message")]
#[case::argument(r#"info!("for {}", name)"#, Rule::MessageValue, "name")]
#[case::message_from_a_number("info!(3)", Rule::MessageValue, "message")]
#[case::message_from_a_sum(r#"info!("x", 1 + count)"#, Rule::MessageValue, "message")]
#[case::message_from_a_call(r#"info!("x", text(1))"#, Rule::MessageValue, "message")]
#[case::told(r#"info!("{told}")"#, Rule::MessageValue, "message")]
#[case::told_argument(r#"info!("{}", told)"#, Rule::MessageValue, "told")]
#[case::told_nowhere(r#"info!("{}", words::told)"#, Rule::MessageValue, "message")]
#[case::unknown_name(r#"info!("{done}")"#, Rule::MessageValue, "message")]
#[case::told_field("info!(message = told)", Rule::MessageValue, "message")]
#[case::told_display("info!(message = %told)", Rule::MessageValue, "message")]
#[case::told_debug("info!(message = ?told)", Rule::MessageValue, "message")]
#[case::failure_told("log_failure!(WARN, failure, told)", Rule::MessageValue, "log_failure")]
#[case::one_letter_error(r#"warn!(count = %e, "x")"#, Rule::RawError, "count")]
#[case::named_error(r#"warn!(count = %io_error, "x")"#, Rule::RawError, "count")]
#[case::text_of_an_error(r#"warn!(count = text, "x")"#, Rule::RawError, "count")]
#[case::error_in_a_format(r#"warn!(count = format!("{e}"), "x")"#, Rule::RawError, "count")]
#[case::personal(r#"info!(count = %user.email, "x")"#, Rule::PersonalValue, "count")]
#[case::credential(r#"info!(count = session_id, "x")"#, Rule::PersonalValue, "count")]
#[case::copy_of_personal_data(r#"info!(count = address, "x")"#, Rule::PersonalValue, "count")]
#[case::short_copy(r#"info!(%address, "x")"#, Rule::PersonalValue, "address")]
#[case::short_text_of_an_error(r#"info!(text, "x")"#, Rule::RawError, "text")]
#[case::failure_message(
    r#"log_failure!(WARN, failure, "for {name}")"#,
    Rule::MessageValue,
    "log_failure"
)]
#[case::failure_call(
    r#"log_failure!(WARN, failure, format!("x"))"#,
    Rule::MessageValue,
    "log_failure"
)]
#[case::failure_without_a_message("log_failure!(WARN, failure)", Rule::MessageValue, "log_failure")]
#[case::failure_debug(
    r#"log_failure!(WARN, failure, "x"; count = ?all)"#,
    Rule::DebugValue,
    "count"
)]
fn an_unsafe_statement_breaks_its_rule(
    #[case] source: &str,
    #[case] rule: Rule,
    #[case] subject: &str,
) {
    assert!(
        broken(source).contains(&(rule, subject.to_owned())),
        "{:?}",
        broken(source)
    );
}

#[rstest]
#[case("name", 1)]
#[case("READY", 0)]
fn a_hole_with_a_width_is_judged_by_its_name(#[case] name: &str, #[case] findings: usize) {
    let source = format!("info!(\"for {{{name}{}}}\")", ":>8");

    assert_eq!(broken(&source).len(), findings);
}

#[rstest]
#[case("?")]
#[case("#?")]
fn a_debug_format_inside_a_value_is_found(#[case] width: &str) {
    let source = format!("info!(count = format!(\"{{:{width}}}\", all))");

    assert_eq!(broken(&source), [(Rule::DebugValue, "count".to_owned())]);
}

#[test]
fn a_statement_that_is_no_error_entry_names_the_level_elsewhere() {
    assert_eq!(
        broken(r#"event!(Level::INFO, count = Level::ERROR, "x")"#),
        []
    );
}

#[rstest]
#[case("info", Some(Kind::Event))]
#[case("warn_span", Some(Kind::Span))]
#[case("log_failure", Some(Kind::Failure))]
#[case("println", None)]
fn only_the_log_macros_have_a_kind(#[case] name: &str, #[case] kind: Option<Kind>) {
    assert_eq!(Kind::of(name), kind);
}

#[rstest]
#[case::known("count", "3", &[])]
#[case::unknown("user", "3", &[Rule::UnknownField])]
#[case::error("count", "field::display(&e)", &[Rule::RawError])]
#[case::personal("count", "user.email.as_str()", &[Rule::PersonalValue])]
#[case::debug("count", "field::debug(all)", &[Rule::DebugValue])]
fn a_recorded_value_is_judged_like_a_field(
    #[case] name: &str,
    #[case] value: &str,
    #[case] rules: &[Rule],
) {
    let value: Vec<_> = value.parse::<TokenStream>().unwrap().into_iter().collect();
    let context = Context {
        line: 1,
        fields: &["count".to_owned()].into(),
        names: &names(),
    };

    let found = check_record(name, &value, context);

    let found: Vec<_> = found.into_iter().map(|finding| finding.rule).collect();
    assert_eq!(found, rules);
}
