use iam_domain::PendingValidation;
use rstest::rstest;

use super::{BypassVariables, Declared, VariableValue, VariableValues};

/// The members of a `variables` object.
struct Given(Vec<(&'static str, VariableValue)>);

impl VariableValues for Given {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn value(&self, name: &str) -> Option<VariableValue> {
        self.0
            .iter()
            .find(|(given, _value)| *given == name)
            .map(|(_name, value)| *value)
    }
}

/// The variables of an operation that declares `declared`, each as `(name, type)`.
fn declaring(declared: &[(&str, &str)]) -> Option<BypassVariables> {
    let mut pending = PendingValidation::default();
    for (name, type_text) in declared {
        pending.add_variable(name, type_text);
    }
    BypassVariables::of(&pending)
}

fn proven(declared: &[(&str, &str)]) -> BypassVariables {
    declaring(declared).unwrap()
}

/// Whether `variables` accept the object of `members`.
fn accepts(variables: &BypassVariables, members: &[(&'static str, VariableValue)]) -> bool {
    variables.accept(Some(&Given(members.to_vec())))
}

#[rstest]
#[case::int("Int")]
#[case::non_null_int("Int!")]
#[case::float("Float")]
#[case::string("String!")]
#[case::id("ID")]
#[case::boolean("Boolean!")]
fn a_variable_of_a_built_in_scalar_is_proven(#[case] type_text: &str) {
    assert!(declaring(&[("v", type_text)]).is_some());
}

#[rstest]
#[case::list("[Int]")]
#[case::non_null_list("[Int!]!")]
#[case::enum_or_input_object("Color")]
#[case::custom_scalar("DateTime!")]
#[case::doubly_non_null("Int!!")]
fn a_variable_of_any_other_type_is_not_proven(#[case] type_text: &str) {
    assert_eq!(declaring(&[("ok", "Int"), ("v", type_text)]), None);
}

#[test]
fn one_name_declared_with_two_types_is_not_proven() {
    assert_eq!(declaring(&[("v", "Int"), ("v", "String")]), None);
}

#[test]
fn an_operation_without_variables_has_the_default_variables() {
    assert_eq!(proven(&[]), BypassVariables::default());
}

#[rstest]
#[case::int(VariableValue::Integer(7), true)]
#[case::smallest_int(VariableValue::Integer(-2_147_483_648), true)]
#[case::largest_int(VariableValue::Integer(2_147_483_647), true)]
#[case::int_past_32_bits(VariableValue::Integer(2_147_483_648), false)]
#[case::int_below_32_bits(VariableValue::Integer(-2_147_483_649), false)]
#[case::other_number(VariableValue::Number, false)]
#[case::string(VariableValue::String, false)]
#[case::boolean(VariableValue::Boolean, false)]
#[case::list_or_object(VariableValue::Other, false)]
fn an_int_takes_only_an_integer_within_32_bits(
    #[case] value: VariableValue,
    #[case] expected: bool,
) {
    assert_eq!(accepts(&proven(&[("n", "Int")]), &[("n", value)]), expected);
}

#[rstest]
#[case::float_takes_a_fraction("Float", VariableValue::Number, true)]
#[case::float_takes_an_integer("Float", VariableValue::Integer(3), true)]
#[case::float_refuses_a_string("Float", VariableValue::String, false)]
#[case::float_refuses_a_list("Float", VariableValue::Other, false)]
#[case::string_takes_a_string("String", VariableValue::String, true)]
#[case::string_refuses_a_number("String", VariableValue::Integer(1), false)]
#[case::string_refuses_a_boolean("String", VariableValue::Boolean, false)]
#[case::id_takes_a_string("ID", VariableValue::String, true)]
#[case::id_takes_a_64_bit_integer("ID", VariableValue::Integer(i64::MIN), true)]
#[case::id_refuses_another_number("ID", VariableValue::Number, false)]
#[case::id_refuses_a_boolean("ID", VariableValue::Boolean, false)]
#[case::id_refuses_an_object("ID", VariableValue::Other, false)]
#[case::boolean_takes_a_boolean("Boolean", VariableValue::Boolean, true)]
#[case::boolean_refuses_a_number("Boolean", VariableValue::Integer(1), false)]
#[case::boolean_refuses_a_string("Boolean", VariableValue::String, false)]
fn each_built_in_scalar_takes_only_what_it_coerces(
    #[case] type_text: &str,
    #[case] value: VariableValue,
    #[case] expected: bool,
) {
    assert_eq!(
        accepts(&proven(&[("v", type_text)]), &[("v", value)]),
        expected
    );
}

#[rstest]
#[case::nullable_given_null("Int", Some(VariableValue::Null), true)]
#[case::nullable_missing("Int", None, true)]
#[case::non_null_given_null("Int!", Some(VariableValue::Null), false)]
#[case::non_null_missing("Int!", None, false)]
#[case::non_null_given_a_value("Int!", Some(VariableValue::Integer(1)), true)]
#[case::non_null_given_a_bad_value("ID!", Some(VariableValue::Boolean), false)]
fn a_non_null_variable_needs_a_value_and_a_nullable_one_takes_null_or_nothing(
    #[case] type_text: &str,
    #[case] value: Option<VariableValue>,
    #[case] expected: bool,
) {
    let members: Vec<_> = value.map(|value| ("v", value)).into_iter().collect();

    assert_eq!(accepts(&proven(&[("v", type_text)]), &members), expected);
}

#[test]
fn absent_variables_are_accepted_unless_a_variable_is_non_null() {
    assert!(proven(&[]).accept(None));
    assert!(proven(&[("a", "Int"), ("b", "String")]).accept(None));
    assert!(!proven(&[("a", "Int"), ("b", "String!")]).accept(None));
}

#[test]
fn a_member_that_the_operation_does_not_declare_keeps_the_router() {
    let variables = proven(&[("n", "Int")]);

    assert!(accepts(&variables, &[]));
    assert!(accepts(&variables, &[("n", VariableValue::Integer(1))]));
    assert!(!accepts(
        &variables,
        &[
            ("n", VariableValue::Integer(1)),
            ("m", VariableValue::Integer(2))
        ]
    ));
    assert!(!accepts(&variables, &[("m", VariableValue::Null)]));
    assert!(!accepts(
        &proven(&[]),
        &[("first", VariableValue::Integer(2))]
    ));
}

#[test]
fn every_declared_variable_must_coerce() {
    let variables = proven(&[("n", "Int"), ("after", "ID"), ("text", "String!")]);
    let all = |n, after| {
        accepts(
            &variables,
            &[("n", n), ("after", after), ("text", VariableValue::String)],
        )
    };

    assert!(all(VariableValue::Integer(1), VariableValue::String));
    assert!(accepts(&variables, &[("text", VariableValue::String)]));
    assert!(!all(VariableValue::String, VariableValue::String));
    assert!(!all(VariableValue::Integer(1), VariableValue::Boolean));
    assert!(!accepts(
        &variables,
        &[
            ("n", VariableValue::Integer(1)),
            ("after", VariableValue::String)
        ]
    ));
}

#[test]
fn weighs_each_declared_variable_with_its_name() {
    assert_eq!(proven(&[]).weight(), 0);
    assert_eq!(
        proven(&[("n", "Int"), ("after", "ID!")]).weight(),
        2 * size_of::<Declared>() + "n".len() + "after".len()
    );
}
