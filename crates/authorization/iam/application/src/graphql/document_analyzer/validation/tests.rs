use std::fmt::Write as _;

use iam_domain::{
    ArgumentUse, ArgumentValue, DocumentLimits, GraphQlCoordinate, GraphQlDocumentAnalyzer as _,
    GraphQlSchemaParser as _, PendingValidation,
};
use rstest::rstest;

use super::MAX_VISITS;
use crate::graphql::{AsyncGraphQlDocumentAnalyzer, AsyncGraphQlSchemaParser};

const SDL: &str = "
type Query {
  me: User
  node(id: ID): Node
  search: [SearchResult]
  orders: [Order]
}
interface Node { id: ID }
type User implements Node { id: ID name: String friend: User }
type Order implements Node { id: ID total: Int }
union SearchResult = User | Order
";

/// What the analysis of the operation `name` of `document` leaves to the argument definitions.
fn pending_of(document: &str, name: Option<&str>) -> Option<PendingValidation> {
    let graph = AsyncGraphQlSchemaParser.parse(SDL).unwrap();
    AsyncGraphQlDocumentAnalyzer
        .analyze(document, name, &graph, &DocumentLimits::decision_api())
        .unwrap()
        .pending_validation()
        .cloned()
}

fn pending(document: &str) -> Option<PendingValidation> {
    pending_of(document, None)
}

fn at(text: &str) -> GraphQlCoordinate {
    GraphQlCoordinate::parse(text).unwrap()
}

fn used(coordinate: &str, arguments: &[(&str, ArgumentValue)]) -> ArgumentUse {
    ArgumentUse {
        coordinate: at(coordinate),
        arguments: arguments
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    }
}

#[test]
fn records_every_field_selection_with_its_arguments_and_the_fields_one_name_merges() {
    let pending = pending(
        "query($a: ID!) { node(id: $a) { id ... on User { id name __typename } } \
         search { ... on Order { total } } }",
    )
    .unwrap();

    assert_eq!(
        pending.uses().cloned().collect::<Vec<_>>(),
        [
            used("Node.id", &[]),
            used("Order.total", &[]),
            used(
                "Query.node",
                &[("id", ArgumentValue::Variable("ID!".to_owned()))]
            ),
            used("Query.search", &[]),
            used("User.id", &[]),
            used("User.name", &[]),
        ]
    );
    assert_eq!(
        pending.same_types().cloned().collect::<Vec<_>>(),
        [(at("Node.id"), at("User.id"))]
    );
}

#[test]
fn records_every_declared_variable_with_its_type_including_one_read_in_a_fragment() {
    let pending = pending(
        "query($a: ID!, $b: [ID], $c: ID) { node(id: $a) { id } ...F b: node(id: [$b]) { id } } \
         fragment F on Query { c: node(id: $c) { id } }",
    )
    .unwrap();

    assert_eq!(
        pending.variables().collect::<Vec<_>>(),
        [("a", "ID!"), ("b", "[ID]"), ("c", "ID")]
    );
}

#[test]
fn records_no_variable_for_an_operation_without_any() {
    assert_eq!(pending("{ me { id } }").unwrap().variables().count(), 0);
}

#[test]
fn reads_the_kind_of_every_literal() {
    let pending = pending(
        r#"{ a: node(id: 1) { id } b: node(id: 3000000000) { id } c: node(id: 1.5) { id }
           d: node(id: "x") { id } e: node(id: true) { id } f: node(id: null) { id }
           g: node(id: RED) { id } h: node(id: [1]) { id } i: node(id: { a: 1 }) { id } }"#,
    )
    .unwrap();

    let mut values: Vec<ArgumentValue> = pending
        .uses()
        .flat_map(|each| each.arguments.iter().map(|(_name, value)| value.clone()))
        .collect();
    values.dedup();
    assert_eq!(
        values,
        [
            ArgumentValue::Null,
            ArgumentValue::Int,
            ArgumentValue::Float,
            ArgumentValue::String,
            ArgumentValue::Boolean,
            ArgumentValue::Other,
        ]
    );
}

#[rstest]
#[case::fragments_merged_with_the_same_field("{ me { ...F name } } fragment F on User { name }")]
#[case::variable_read_inside_a_list("query($a: ID) { node(id: [$a]) { id } }")]
#[case::variable_read_inside_an_object("query($a: ID) { node(id: { a: $a }) { id } }")]
#[case::variable_read_twice("query($a: ID) { node(id: $a) { id } b: node(id: $a) { id } }")]
#[case::same_arguments_under_one_name("{ node(id: 1) { id } node(id: 1) { __typename } }")]
#[case::named_single_operation("query One { me { id } }")]
fn vouches_for_a_plain_document(#[case] document: &str) {
    assert!(pending(document).is_some());
}

#[rstest]
#[case::operation_directive("query @x { me { id } }")]
#[case::fragment_definition_directive("{ me { ...F } } fragment F on User @x { id }")]
#[case::field_directive("{ me @include(if: true) { id } }")]
#[case::inline_fragment_directive("{ me { ... @include(if: true) { id } } }")]
#[case::fragment_spread_directive("{ me { ...F @include(if: true) } } fragment F on User { id }")]
#[case::variable_declared_twice("query($a: ID, $a: ID) { node(id: $a) { id } }")]
#[case::variable_with_a_default("query($a: ID = 1) { node(id: $a) { id } }")]
#[case::variable_with_a_directive("query($a: ID @x) { node(id: $a) { id } }")]
#[case::undefined_variable("{ node(id: $a) { id } }")]
#[case::undefined_variable_inside_a_list("{ node(id: [$a]) { id } }")]
#[case::unused_variable("query($a: ID) { me { id } }")]
#[case::unused_fragment("{ me { id } } fragment F on User { name }")]
#[case::argument_given_twice("{ node(id: 1, id: 2) { id } }")]
#[case::typename_with_an_argument("{ me { id __typename(a: 1) } }")]
#[case::typename_with_a_selection("{ me { __typename { id } } }")]
#[case::introspection_field("{ __schema { queryType { name } } me { id } }")]
#[case::one_name_for_two_fields("{ a: me { id } a: orders { id } }")]
#[case::one_name_for_two_argument_values("{ node(id: 1) { id } node(id: 2) { id } }")]
#[case::one_name_with_and_without_arguments("{ node(id: 1) { id } node { id } }")]
#[case::one_name_for_a_field_and_typename("{ me { id: __typename id } }")]
#[case::conflict_below_a_merged_field("{ me { a: id } me { a: name } }")]
fn does_not_vouch_for_a_document_the_router_may_refuse(#[case] document: &str) {
    assert_eq!(pending(document), None);
}

#[test]
fn does_not_vouch_for_a_document_of_several_operations() {
    assert_eq!(
        pending_of("query A { me { id } } query B { orders { id } }", Some("A")),
        None
    );
}

/// A document whose `levels` fragments each spread the next one twice, so it expands to
/// `2^levels` selections of `name`.
fn doubling(levels: usize) -> String {
    let mut document = String::from("{ me { ...F0 } } ");
    for (index, next) in (0..levels).zip(1..) {
        write!(
            document,
            "fragment F{index} on User {{ ...F{next} ...F{next} }} "
        )
        .unwrap();
    }
    write!(document, "fragment F{levels} on User {{ name }}").unwrap();
    document
}

#[test]
fn stops_at_the_visit_budget_rather_than_expanding_every_fragment() {
    // 2^(n+1) + 2^n selections at most: every spread of every level, then every `name`.
    let within = MAX_VISITS.ilog2() - 2;
    let past = MAX_VISITS.ilog2() + 1;

    assert!(pending(&doubling(within.try_into().unwrap())).is_some());
    assert_eq!(pending(&doubling(past.try_into().unwrap())), None);
}

/// `{ me { name … } }` with `names` selections of `name`: the walk visits `me` and then each
/// `name` once, so it visits `names + 1` selections.
fn flat(names: usize) -> String {
    format!("{{ me {{ {} }} }}", "name ".repeat(names))
}

/// What the analysis of `document` leaves to the argument definitions, under limits whose byte
/// and coordinate limits admit documents of tens of thousands of selections.
fn pending_unbounded(document: &str) -> Option<PendingValidation> {
    let graph = AsyncGraphQlSchemaParser.parse(SDL).unwrap();
    let limits = DocumentLimits {
        coordinates: 4 * MAX_VISITS,
        ..DocumentLimits::decision_api().with_bytes(1 << 20)
    };
    AsyncGraphQlDocumentAnalyzer
        .analyze(document, None, &graph, &limits)
        .unwrap()
        .pending_validation()
        .cloned()
}

#[test]
fn the_visit_budget_admits_exactly_max_visits_selections() {
    assert!(pending_unbounded(&flat(MAX_VISITS - 1)).is_some());
    assert_eq!(pending_unbounded(&flat(MAX_VISITS)), None);
}
