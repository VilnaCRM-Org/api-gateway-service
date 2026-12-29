use proc_macro2::TokenStream;
use rstest::rstest;

use super::*;

/// What `name` stands for at the last token of `source`, which is one block.
fn origin(source: &str, name: &str) -> Option<Origin> {
    let source: TokenStream = source.parse().unwrap();
    let tokens: Vec<_> = source.into_iter().collect();
    let mut names = Names::default();
    names.open();
    for index in 0..=tokens.len() {
        names.learn(&tokens, index);
    }
    names.origin(name)
}

#[rstest]
#[case::literal(r#"let text = "a";"#)]
#[case::typed(r#"let text: &str = "a";"#)]
#[case::borrowed(r#"let text = &"a";"#)]
#[case::constant("let text = READY_2;")]
#[case::path("let text = texts::READY;")]
#[case::parentheses(r#"let text = ("a");"#)]
#[case::other_name(r#"let one = "a"; let text = one;"#)]
#[case::choice(r#"let text = if a { "a" } else if b { "b" } else { READY };"#)]
#[case::arms(r#"let text = match a { B(_) => "a", C => { "b" } _ => READY };"#)]
#[case::concat(r#"let text = concat!("a", "b");"#)]
#[case::parameter("fn a(b: u8, text: &'static str) {}")]
#[case::generic_parameter("fn a<F: Fn(u8) -> u8>(text: &'static str) {}")]
#[case::simple_parameter("fn a<F>(text: &'static str) {}")]
#[case::declared_type("let text: &'static str = words(a);")]
#[case::used_in_a_loop(r#"let text = "a"; for b in list(text) { x }"#)]
fn a_text_of_the_source_is_fixed(#[case] source: &str) {
    assert_eq!(origin(source, "text"), Some(Origin::Fixed));
}

#[rstest]
#[case::format(r#"let text = format!("{a}");"#)]
#[case::call("let text = words(a);")]
#[case::nothing_yet("let text;")]
#[case::mutable(r#"let mut text = "a";"#)]
#[case::borrowed_parameter("fn a(text: &str) {}")]
#[case::owned_parameter("fn a(text: String) {}")]
#[case::closure(r#"let text = "a"; |text| 1"#)]
#[case::moving_closure(r#"let text = "a"; move |(text, b)| 1"#)]
#[case::shadowed(r#"let text = "a"; let text = words(a);"#)]
#[case::pattern(r#"let text = "a"; let (text, b) = pair;"#)]
#[case::path_pattern(r#"let text = "a"; let a::B(text) = pair else { x };"#)]
#[case::condition(r#"let text = "a"; if let text = "b" { x }"#)]
#[case::second_condition(r#"let text = "a"; if b && let text = "b" { x }"#)]
#[case::loop_name(r#"let text = "a"; for text in list { x }"#)]
#[case::arm(r#"let text = "a"; b => 1, Some(text) => 2"#)]
#[case::choice_without_an_end(r#"let text = if a { "a" };"#)]
#[case::choice_with_a_value(r#"let text = if a { "a" } else { name };"#)]
#[case::arm_with_a_value(r#"let text = match a { B => "a", C => name };"#)]
#[case::no_arm("let text = match a { };")]
#[case::other_macro(r#"let text = a::words! { B => "a" };"#)]
#[case::list(r#"let text = ["a"];"#)]
fn any_other_text_is_not_fixed(#[case] source: &str) {
    assert_eq!(origin(source, "text"), Some(Origin::Other));
}

#[rstest]
#[case::text("let text = error.to_string();", Origin::Error)]
#[case::format(r#"let text = format!("no: {error}");"#, Origin::Error)]
#[case::format_argument(r#"let text = format!("{}", io_error);"#, Origin::Error)]
#[case::copy_of_a_copy("let one = error.to_string(); let text = &one;", Origin::Error)]
#[case::personal("let text = user.email.clone();", Origin::Personal)]
#[case::personal_copy("let one = user.email; let text = one.as_str();", Origin::Personal)]
#[case::request("let text = request.uri();", Origin::Other)]
#[case::part_of_a_request("let text = payload.to_string();", Origin::Personal)]
#[case::result("let text = load().await;", Origin::Result)]
#[case::output("let mut text = std::io::stdout();", Origin::Output)]
#[case::mutable_copy("let mut text = error.to_string();", Origin::Error)]
#[case::answer("let text = kind_of(&error);", Origin::Other)]
#[case::method("let text = token.kind();", Origin::Other)]
#[case::decided("let text = if email { a } else { b };", Origin::Other)]
#[case::matched("let text = match error { _ => a };", Origin::Other)]
#[case::awaited("let text = token.await;", Origin::Result)]
fn a_copy_keeps_what_it_came_from(#[case] source: &str, #[case] expected: Origin) {
    assert_eq!(origin(source, "text"), Some(expected));
}

#[test]
fn a_name_is_known_in_its_block_and_the_ones_inside() {
    let tokens: Vec<_> = r#"let text = "a";"#.parse::<TokenStream>().unwrap().into_iter().collect();
    let mut names = Names::default();
    names.open();
    names.open();
    names.learn(&tokens, 0);
    names.open();

    assert!(names.is_fixed_name("text"));
    names.close();
    names.close();
    assert!(!names.is_fixed_name("text"));
    assert_eq!(names.origin("text"), None);
}

#[rstest]
#[case::operator(r#"let text = "a"; a | text | b"#)]
#[case::either(r#"let text = "a"; a || text"#)]
#[case::division(r#"let text = "a"; (a) | text"#)]
#[case::comparison(r#"let text = "a"; a >= text"#)]
#[case::other_function(r#"let text = "a"; fn b"#)]
#[case::inner_function(r#"let text = "a"; fn b<A>"#)]
fn a_sign_that_opens_no_pattern_changes_nothing(#[case] source: &str) {
    assert_eq!(origin(source, "text"), Some(Origin::Fixed));
}

#[rstest]
#[case("READY", true)]
#[case("READY_2", true)]
#[case("Ready", false)]
#[case("_READY", false)]
#[case("ready", false)]
#[case("", false)]
fn a_constant_is_written_in_capitals(#[case] name: &str, #[case] expected: bool) {
    assert_eq!(is_constant(name), expected);
}

#[test]
fn a_name_outside_every_block_is_not_kept() {
    let source: TokenStream = r#"let text = "a";"#.parse().unwrap();
    let tokens: Vec<_> = source.into_iter().collect();
    let mut names = Names::default();

    names.learn(&tokens, 0);

    assert_eq!(names.origin("text"), None);
}
