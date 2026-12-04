use rstest::rstest;

use super::{RootTypes, SubgraphName, SubgraphType, SubgraphTypeKind};
use crate::value_object::service_name::ServiceName;

fn subgraph(service: &str) -> SubgraphName {
    SubgraphName::new(ServiceName::new(service).unwrap())
}

#[rstest]
#[case::plain("stub", "STUB")]
#[case::dashes_and_digits("user-service-2", "USER_SERVICE_2")]
#[case::iam("iam", "IAM")]
fn the_graph_value_is_the_service_in_upper_case_with_underscores(
    #[case] service: &str,
    #[case] expected: &str,
) {
    assert_eq!(subgraph(service).graph_value(), expected);
}

#[test]
fn a_subgraph_names_its_service_and_prints_as_it() {
    let name = subgraph("user-service");

    assert_eq!(name.service(), &ServiceName::new("user-service").unwrap());
    assert_eq!(name.to_string(), "user-service");
}

#[test]
fn the_default_roots_are_query_mutation_and_subscription() {
    let roots = RootTypes::default();

    assert_eq!(roots.query, "Query");
    assert_eq!(roots.mutation, "Mutation");
    assert_eq!(roots.subscription, "Subscription");
}

#[test]
fn a_new_type_has_its_kind_and_nothing_else() {
    let definition = SubgraphType::new(SubgraphTypeKind::Enum);

    assert_eq!(definition.kind, SubgraphTypeKind::Enum);
    assert_eq!(definition.implements, Vec::<String>::new());
    assert_eq!(definition.fields, Vec::new());
    assert_eq!(definition.input_fields, Vec::new());
    assert_eq!(definition.members, Vec::<String>::new());
    assert_eq!(definition.keys, Vec::new());
}
