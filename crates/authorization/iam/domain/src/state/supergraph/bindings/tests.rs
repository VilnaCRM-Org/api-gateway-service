use super::*;
use crate::federation::registration::SubgraphPath;
use crate::value_object::identifier::UpstreamId;
use crate::value_object::service_name::ServiceName;

const SDL: &str = "enum join__Graph {\n  IAM @join__graph(name: \"iam\", url: \"http://app:8080/graphql\")\n  ORDER_BOOK @join__graph(name: \"order-book\", url: \"http://orders:8080/graphql\")\n  STUB @join__graph(name: \"stub\", url: \"http://federation-stub:8080/graphql\")\n}";

fn subgraph(service: &str) -> SubgraphName {
    SubgraphName::new(ServiceName::new(service).unwrap())
}

fn binding(upstream: &str, path: &str) -> SubgraphBinding {
    SubgraphBinding {
        upstream_id: UpstreamId::parse(upstream).unwrap(),
        path: SubgraphPath::new(path).unwrap(),
    }
}

const FIRST: &str = "0193a5a0-0000-7000-8000-000000000001";
const SECOND: &str = "0193a5a0-0000-7000-8000-000000000002";

#[test]
fn the_bindings_of_a_supergraph_name_the_graphs_it_lists_by_their_graph_value() {
    let bindings = SubgraphBindings::of(
        SDL,
        [
            (subgraph("stub"), binding(FIRST, "/graphql")),
            (subgraph("order-book"), binding(SECOND, "/api/graphql")),
        ],
    );

    assert_eq!(bindings.get("STUB"), Some(&binding(FIRST, "/graphql")));
    assert_eq!(
        bindings.get("ORDER_BOOK"),
        Some(&binding(SECOND, "/api/graphql"))
    );
    assert_eq!(bindings.get("IAM"), None);
    assert!(!bindings.is_empty());
}

#[test]
fn a_bound_service_that_takes_no_part_in_the_supergraph_is_left_out() {
    let bindings = SubgraphBindings::of(
        SDL,
        [
            (subgraph("billing"), binding(FIRST, "/graphql")),
            (subgraph("stu"), binding(SECOND, "/graphql")),
        ],
    );

    assert!(bindings.is_empty());
    assert_eq!(bindings, SubgraphBindings::default());
}

#[test]
fn the_bindings_display_and_iterate_in_graph_order() {
    let bindings = SubgraphBindings::of(
        SDL,
        [
            (subgraph("stub"), binding(FIRST, "/graphql")),
            (subgraph("iam"), binding(SECOND, "/internal/graphql")),
        ],
    );

    assert_eq!(
        bindings.to_string(),
        format!("IAM={SECOND}/internal/graphql,STUB={FIRST}/graphql")
    );
    assert_eq!(
        bindings.iter().map(|(graph, _)| graph).collect::<Vec<_>>(),
        ["IAM", "STUB"]
    );
    assert_eq!(SubgraphBindings::default().to_string(), "");
}

#[test]
fn decoded_bindings_keep_every_valid_graph_value() {
    let bindings = SubgraphBindings::decoded([
        ("STUB".to_owned(), binding(FIRST, "/graphql")),
        ("ORDER_BOOK_2".to_owned(), binding(SECOND, "/graphql")),
    ])
    .unwrap();

    assert_eq!(bindings.get("STUB"), Some(&binding(FIRST, "/graphql")));
    assert_eq!(
        bindings.get("ORDER_BOOK_2"),
        Some(&binding(SECOND, "/graphql"))
    );
}

#[test]
fn decoded_bindings_refuse_a_value_that_no_graph_can_have() {
    for graph in ["", "stub", "STUB-1", "ST UB"] {
        assert_eq!(
            SubgraphBindings::decoded([(graph.to_owned(), binding(FIRST, "/graphql"))]),
            Err(InvalidStateRecord::Field { field: "bindings" }),
            "{graph:?}"
        );
    }
}
