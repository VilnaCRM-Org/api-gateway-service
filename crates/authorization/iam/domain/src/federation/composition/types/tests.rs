use std::collections::BTreeSet;

use rstest::rstest;

use super::{key_fields, one_kind};
use crate::federation::subgraph::{SubgraphName, SubgraphType, SubgraphTypeKind};
use crate::value_object::service_name::ServiceName;

#[rstest]
#[case::one("id", &["id"])]
#[case::two("id sku", &["id", "sku"])]
#[case::nested("id organization { id name }", &["id", "organization"])]
#[case::nested_without_spaces("organization{id} id", &["id", "organization"])]
#[case::deeply_nested("a { b { c } d } e", &["a", "e"])]
#[case::arguments("upc(format: SHORT) sku_2", &["sku_2", "upc"])]
#[case::empty("", &[])]
fn a_key_field_set_yields_its_top_level_field_names(
    #[case] field_set: &str,
    #[case] expected: &[&str],
) {
    assert_eq!(
        key_fields(field_set),
        expected.iter().copied().collect::<BTreeSet<_>>()
    );
}

#[test]
fn definitions_have_one_kind_when_every_kind_equals_the_first() {
    let stub = SubgraphName::new(ServiceName::new("stub").unwrap());
    let object = SubgraphType::new(SubgraphTypeKind::Object);
    let enumeration = SubgraphType::new(SubgraphTypeKind::Enum);

    assert!(one_kind(&[]));
    assert!(one_kind(&[(&stub, &object), (&stub, &object)]));
    assert!(!one_kind(&[
        (&stub, &object),
        (&stub, &object),
        (&stub, &enumeration)
    ]));
}
