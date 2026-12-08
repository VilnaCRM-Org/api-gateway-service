use super::{ArgumentUse, ArgumentValue, PendingValidation};
use crate::value_object::graphql_coordinate::GraphQlCoordinate;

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
fn the_default_holds_nothing() {
    let pending = PendingValidation::default();

    assert!(pending.is_empty());
    assert_eq!(pending.len(), 0);
    assert_eq!(pending.uses().count(), 0);
    assert_eq!(pending.same_types().count(), 0);
    assert_eq!(pending.variables().count(), 0);
}

#[test]
fn keeps_each_use_once() {
    let mut pending = PendingValidation::default();
    let search = used("Query.search", &[("text", ArgumentValue::String)]);

    pending.add_use(search.clone());
    pending.add_use(search.clone());
    pending.add_use(used("Query.items", &[]));

    assert_eq!(pending.len(), 2);
    assert!(!pending.is_empty());
    assert!(pending.uses().any(|each| *each == search));
}

#[test]
fn records_a_merge_of_two_fields_but_not_of_one_field_with_itself() {
    let mut pending = PendingValidation::default();

    pending.add_same_type(&at("Leaf.tag"), &at("Leaf.tag"));
    assert!(pending.is_empty());

    pending.add_same_type(&at("Leaf.tag"), &at("Branch.tag"));
    assert_eq!(
        pending.same_types().collect::<Vec<_>>(),
        [&(at("Leaf.tag"), at("Branch.tag"))]
    );
}

#[test]
fn the_union_holds_the_records_of_both() {
    let mut left = PendingValidation::default();
    left.add_use(used("Query.items", &[]));
    left.add_same_type(&at("Leaf.id"), &at("Branch.id"));
    let mut right = PendingValidation::default();
    right.add_use(used("Query.items", &[]));
    right.add_use(used(
        "Query.search",
        &[("after", ArgumentValue::Variable("ID!".to_owned()))],
    ));

    let union = left.union(&right);

    assert_eq!(union.uses().count(), 2);
    assert_eq!(union.same_types().count(), 1);
    assert_eq!(union.len(), 3);
}

#[test]
fn keeps_each_declared_variable_once_with_its_type() {
    let mut pending = PendingValidation::default();

    pending.add_variable("n", "Int");
    pending.add_variable("n", "Int");
    pending.add_variable("after", "ID!");

    assert_eq!(
        pending.variables().collect::<Vec<_>>(),
        [("after", "ID!"), ("n", "Int")]
    );
    assert_eq!(pending.len(), 2);
}

#[test]
fn the_union_keeps_the_variables_of_both_even_under_one_name() {
    let mut left = PendingValidation::default();
    left.add_variable("n", "Int");
    let mut right = PendingValidation::default();
    right.add_variable("n", "Int");
    right.add_variable("n", "String");

    let union = left.union(&right);

    assert_eq!(
        union.variables().collect::<Vec<_>>(),
        [("n", "Int"), ("n", "String")]
    );
    assert_eq!(union.len(), 2);
}
