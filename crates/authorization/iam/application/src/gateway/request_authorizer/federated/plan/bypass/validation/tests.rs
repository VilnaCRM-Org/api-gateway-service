use iam_domain::{ArgumentUse, ArgumentValue, ChunkId, GraphQlCoordinate, PendingValidation};
use rstest::rstest;

use super::{accepts, passes};
use crate::gateway::snapshot_reads::FederatedTypeGraph;

const SUPERGRAPH: &str = r#"schema
  @link(url: "https://specs.apollo.dev/link/v1.0")
  @link(url: "https://specs.apollo.dev/join/v0.3", for: EXECUTION)
{
  query: Query
}

directive @join__field(graph: join__Graph, requires: join__FieldSet, provides: join__FieldSet, type: String, external: Boolean, override: String, usedOverridden: Boolean) repeatable on FIELD_DEFINITION | INPUT_FIELD_DEFINITION

directive @join__graph(name: String!, url: String!) on ENUM_VALUE

directive @join__type(graph: join__Graph!, key: join__FieldSet, extension: Boolean! = false, resolvable: Boolean! = true, isInterfaceObject: Boolean! = false) repeatable on OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT | SCALAR

scalar join__FieldSet

enum join__Graph {
  ALPHA @join__graph(name: "alpha", url: "http://alpha:8080/graphql")
}

type Query @join__type(graph: ALPHA) {
  search(text: String!, page: Int! = 1, after: ID): [String!]!
  version: String
  count: Int
}
"#;

fn graph() -> FederatedTypeGraph {
    FederatedTypeGraph::parse(ChunkId::new("f1").unwrap(), SUPERGRAPH).unwrap()
}

fn at(text: &str) -> GraphQlCoordinate {
    GraphQlCoordinate::parse(text).unwrap()
}

fn with_use(coordinate: &str, arguments: &[(&str, ArgumentValue)]) -> PendingValidation {
    let mut pending = PendingValidation::default();
    pending.add_use(ArgumentUse {
        coordinate: at(coordinate),
        arguments: arguments
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    });
    pending
}

#[rstest]
#[case::same_variable_type("String!", ArgumentValue::Variable("String!".to_owned()), true)]
#[case::non_null_variable_into_nullable("ID", ArgumentValue::Variable("ID!".to_owned()), true)]
#[case::nullable_variable_into_non_null("ID!", ArgumentValue::Variable("ID".to_owned()), false)]
#[case::variable_of_another_type("ID", ArgumentValue::Variable("Int".to_owned()), false)]
#[case::list_variable("[ID!]", ArgumentValue::Variable("[ID!]!".to_owned()), true)]
#[case::null_into_nullable("Int", ArgumentValue::Null, true)]
#[case::null_into_non_null("Int!", ArgumentValue::Null, false)]
#[case::int("Int!", ArgumentValue::Int, true)]
#[case::int_into_float("Float", ArgumentValue::Int, true)]
#[case::float("Float!", ArgumentValue::Float, true)]
#[case::float_into_int("Int", ArgumentValue::Float, false)]
#[case::string("String", ArgumentValue::String, true)]
#[case::string_into_id("ID!", ArgumentValue::String, true)]
#[case::int_into_id("ID", ArgumentValue::Int, true)]
#[case::boolean("Boolean!", ArgumentValue::Boolean, true)]
#[case::string_into_boolean("Boolean", ArgumentValue::String, false)]
#[case::other_literal("Int", ArgumentValue::Other, false)]
#[case::literal_into_custom_scalar("DateTime", ArgumentValue::String, false)]
#[case::literal_into_list("[Int]", ArgumentValue::Int, false)]
fn an_argument_accepts_only_what_its_type_admits(
    #[case] type_text: &str,
    #[case] value: ArgumentValue,
    #[case] expected: bool,
) {
    assert_eq!(accepts(type_text, &value), expected);
}

#[test]
fn nothing_pending_passes() {
    assert!(passes(&graph(), &PendingValidation::default()));
}

#[rstest]
#[case::required_given(&[("text", ArgumentValue::String)], true)]
#[case::every_argument(
    &[("text", ArgumentValue::String), ("page", ArgumentValue::Int), ("after", ArgumentValue::Int)],
    true
)]
#[case::required_missing(&[("after", ArgumentValue::String)], false)]
#[case::unknown(&[("text", ArgumentValue::String), ("first", ArgumentValue::Int)], false)]
#[case::wrong_type(&[("text", ArgumentValue::Int)], false)]
fn the_arguments_of_a_selection_must_be_defined_fit_and_complete(
    #[case] arguments: &[(&str, ArgumentValue)],
    #[case] expected: bool,
) {
    assert_eq!(
        passes(&graph(), &with_use("Query.search", arguments)),
        expected
    );
}

#[test]
fn a_selection_of_a_field_the_supergraph_lacks_fails() {
    assert!(!passes(&graph(), &with_use("Query.missing", &[])));
}

#[test]
fn merged_fields_must_have_the_same_type() {
    let mut same = PendingValidation::default();
    same.add_same_type(&at("Query.version"), &at("Query.version"));
    let mut other = PendingValidation::default();
    other.add_same_type(&at("Query.version"), &at("Query.count"));
    let mut missing = PendingValidation::default();
    missing.add_same_type(&at("Query.version"), &at("Query.missing"));

    assert!(passes(&graph(), &same));
    assert!(!passes(&graph(), &other));
    assert!(!passes(&graph(), &missing));
}
