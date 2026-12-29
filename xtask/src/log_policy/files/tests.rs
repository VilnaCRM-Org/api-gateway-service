use rstest::rstest;

use super::*;

#[rstest]
#[case::common("pub const COMMON: &[&str] = &[\n// c\n\"a\", \"b.c\",\n];", Some(vec!["a", "b.c"]))]
#[case::other_first("const X: &[&str] = &[\"x\"]; const COMMON: [&str; 1] = [\"a\"];", Some(vec!["a"]))]
#[case::empty("const COMMON: &[&str] = &[];", Some(vec![]))]
#[case::other("const X: &[&str] = &[\"x\"];", None)]
#[case::no_array("const COMMON: usize = 3;", None)]
#[case::other_brackets("const COMMON: usize = (3);", None)]
fn the_names_of_a_list_are_read_from_the_source(
    #[case] source: &str,
    #[case] names: Option<Vec<&str>>,
) {
    let tokens: TokenStream = source.parse().unwrap();
    let tokens: Vec<_> = tokens.into_iter().collect();

    let found = listed(&tokens, "COMMON");

    assert_eq!(
        found,
        names.map(|names| names.into_iter().map(str::to_owned).collect())
    );
}

#[rstest]
#[case("/w/crates/shared/infrastructure/src/flags.rs", true)]
#[case("/w/crates/service/src/http/trace.rs", true)]
#[case("/w/crates/shared/application/src/metrics.rs", false)]
#[case("/w/crates/shared/infrastructure/build.rs", false)]
fn causes_are_lost_where_dependencies_are_called(#[case] path: &str, #[case] loses: bool) {
    let scope = scope(Path::new("/w"), Path::new(path));

    assert_eq!(scope.loses_causes, loses);
    assert_eq!(scope.name, path.trim_start_matches("/w/"));
}

#[rstest]
#[case("a/src/lib.rs", true)]
#[case("a/src/tests.rs", false)]
#[case("a/tests/integration/main.rs", false)]
#[case("a/src/query.sql", false)]
fn only_rust_files_outside_the_tests_are_production(#[case] path: &str, #[case] is: bool) {
    assert_eq!(is_production(Path::new(path)), is);
}

#[rstest]
#[case::pair("    LOG_LEVEL: debug", vec![(1, "LOG_LEVEL")])]
#[case::upper_case("a: 1\nRUST_LOG: 'info,service=TRACE'", vec![(2, "RUST_LOG")])]
#[case::list("- name: LOG_LEVEL\n  value: debug", vec![(1, "LOG_LEVEL")])]
#[case::camel_case("logLevel: trace", vec![(1, "logLevel")])]
#[case::info("LOG_LEVEL: info", vec![])]
#[case::next_key("LOG_LEVEL: info\nMODE: debug", vec![])]
#[case::other_key("MODE: debug", vec![])]
#[case::comment("LOG_LEVEL: info # never debug", vec![])]
#[case::part_of_a_word("LOG_LEVEL: debugger", vec![])]
fn a_debug_level_of_a_deployment_is_found(
    #[case] text: &str,
    #[case] expected: Vec<(usize, &str)>,
) {
    let found: Vec<_> = debug_levels(text)
        .into_iter()
        .map(|finding| (finding.line, finding.rule, finding.subject))
        .collect();

    let expected: Vec<_> = expected
        .into_iter()
        .map(|(line, key)| (line, Rule::DebugLevel, key.to_owned()))
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn a_file_that_cannot_be_read_is_named() {
    let failure = read(Path::new("/no/such/file")).unwrap_err();

    assert!(
        failure
            .to_string()
            .starts_with("cannot read /no/such/file: "),
        "{failure}"
    );
}

#[test]
fn a_directory_that_cannot_be_read_is_named() {
    let error = sources(Path::new("/no/such/workspace")).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("cannot read /no/such/workspace/crates"),
        "{error}"
    );
}
