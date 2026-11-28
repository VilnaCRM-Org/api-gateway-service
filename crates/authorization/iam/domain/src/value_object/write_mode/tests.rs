use rstest::rstest;

use super::WriteMode;

#[rstest]
#[case("published", Some(WriteMode::Published))]
#[case("propagated", Some(WriteMode::Propagated))]
#[case("Published", None)]
#[case("", None)]
fn a_mode_is_parsed_from_its_lower_case_name(
    #[case] text: &str,
    #[case] expected: Option<WriteMode>,
) {
    assert_eq!(WriteMode::parse(text), expected);
}

#[rstest]
#[case(WriteMode::Published)]
#[case(WriteMode::Propagated)]
fn a_mode_round_trips_through_its_name(#[case] mode: WriteMode) {
    assert_eq!(WriteMode::parse(mode.as_str()), Some(mode));
}

#[test]
fn the_default_mode_is_published() {
    assert_eq!(WriteMode::default(), WriteMode::Published);
}

#[rstest]
#[case(true, WriteMode::Propagated)]
#[case(false, WriteMode::Published)]
fn a_write_that_removes_a_right_defaults_to_propagated(
    #[case] removes_a_right: bool,
    #[case] expected: WriteMode,
) {
    assert_eq!(WriteMode::revoking(removes_a_right), expected);
}
