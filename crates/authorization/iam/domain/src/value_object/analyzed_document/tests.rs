use super::AnalyzedDocument;
use crate::value_object::coordinate_set::CoordinateSet;
use crate::value_object::graphql_coordinate::GraphQlCoordinate;
use crate::value_object::pending_validation::{ArgumentUse, PendingValidation};
use crate::value_object::permission_flags::PermissionFlags;

#[test]
fn exposes_its_parts() {
    let coordinates: CoordinateSet = std::iter::once((
        GraphQlCoordinate::parse("Query.orders").unwrap(),
        PermissionFlags::NONE,
    ))
    .collect();

    let analyzed = AnalyzedDocument::new(coordinates.clone(), true);

    assert_eq!(analyzed.coordinates(), &coordinates);
    assert!(analyzed.introspection());
    assert_eq!(analyzed.pending_validation(), None);
}

#[test]
fn the_default_selects_nothing() {
    let analyzed = AnalyzedDocument::default();

    assert!(analyzed.coordinates().is_empty());
    assert!(!analyzed.introspection());
    assert_eq!(
        analyzed.pending_validation(),
        Some(&PendingValidation::default())
    );
}

fn selecting(coordinate: &str) -> (CoordinateSet, PendingValidation) {
    let at = GraphQlCoordinate::parse(coordinate).unwrap();
    let coordinates = std::iter::once((at.clone(), PermissionFlags::NONE)).collect();
    let mut pending = PendingValidation::default();
    pending.add_use(ArgumentUse {
        coordinate: at,
        arguments: Vec::new(),
    });
    (coordinates, pending)
}

#[test]
fn keeps_the_validation_it_vouches_for() {
    let (coordinates, pending) = selecting("Query.orders");

    let analyzed =
        AnalyzedDocument::new(coordinates, false).with_pending_validation(pending.clone());

    assert_eq!(analyzed.pending_validation(), Some(&pending));
}

#[test]
fn merging_unites_the_parts_and_vouches_only_when_both_do() {
    let (orders, orders_pending) = selecting("Query.orders");
    let (users, users_pending) = selecting("Query.users");
    let vouched =
        AnalyzedDocument::new(orders.clone(), false).with_pending_validation(orders_pending);
    let other = AnalyzedDocument::new(users.clone(), true).with_pending_validation(users_pending);
    let unvouched = AnalyzedDocument::new(users, false);

    let both = vouched.merged(&other);
    let one = vouched.merged(&unvouched);

    assert_eq!(both.coordinates(), &orders.union(other.coordinates()));
    assert!(both.introspection());
    assert_eq!(
        both.pending_validation().map(PendingValidation::len),
        Some(2)
    );
    assert!(!one.introspection());
    assert_eq!(one.pending_validation(), None);
    assert_eq!(AnalyzedDocument::default().merged(&vouched), vouched);
}
