//! The size of a federated plan (audit finding F2 of Story 8.1 of issue #27): a field selected
//! through an interface reads the marks of the same field of every possible type once, not once
//! per owner of the selected field, so a plan grows linearly with the implementers.

use std::fmt::Write as _;
use std::sync::Arc;

use iam_domain::{
    AnalyzedDocument, ChunkId, CoordinateSet, DecisionReason, GraphQlCoordinate, PermissionFlags,
    PolicySnapshot,
};

use super::{STUB_AND_IAM, allowed, bare, decide_with, denied, entry, federated, published_with};
use crate::gateway::request_authorizer::federated::FederatedAuthorizationPlan;
use crate::gateway::snapshot_reads::FederatedTypeGraph;

/// A supergraph of the subgraphs `alpha` and `beta` whose interface `Node` has `implementers`
/// object types `T000`, `T001`, …, each owned by both subgraphs, with `Query.node` owned by
/// `alpha`.
pub(super) fn wide_interface(implementers: usize) -> String {
    let mut sdl = String::from(
        r#"schema
  @link(url: "https://specs.apollo.dev/link/v1.0")
  @link(url: "https://specs.apollo.dev/join/v0.3", for: EXECUTION)
{
  query: Query
}

directive @join__field(graph: join__Graph, requires: join__FieldSet, provides: join__FieldSet, type: String, external: Boolean, override: String, usedOverridden: Boolean) repeatable on FIELD_DEFINITION | INPUT_FIELD_DEFINITION

directive @join__graph(name: String!, url: String!) on ENUM_VALUE

directive @join__implements(graph: join__Graph!, interface: String!) repeatable on OBJECT | INTERFACE

directive @join__type(graph: join__Graph!, key: join__FieldSet, extension: Boolean! = false, resolvable: Boolean! = true, isInterfaceObject: Boolean! = false) repeatable on OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT | SCALAR

directive @link(url: String, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA

scalar join__FieldSet

enum join__Graph {
  ALPHA @join__graph(name: "alpha", url: "http://alpha:8080/graphql")
  BETA @join__graph(name: "beta", url: "http://beta:8080/graphql")
}

scalar link__Import

enum link__Purpose {
  SECURITY
  EXECUTION
}

interface Node @join__type(graph: ALPHA) @join__type(graph: BETA) {
  id: ID!
}

type Query @join__type(graph: ALPHA) @join__type(graph: BETA) {
  node: Node @join__field(graph: ALPHA)
}
"#,
    );
    for index in 0..implementers {
        write!(
            sdl,
            "\ntype T{index:03} implements Node @join__type(graph: ALPHA, key: \"id\") \
             @join__type(graph: BETA, key: \"id\") @join__implements(graph: ALPHA, interface: \
             \"Node\") @join__implements(graph: BETA, interface: \"Node\") {{\n  id: ID!\n}}\n"
        )
        .unwrap();
    }
    sdl
}

/// The plan of a document that selects `Node.id` over [`wide_interface`] of `implementers`.
fn node_id_plan(implementers: usize) -> FederatedAuthorizationPlan {
    let graph =
        FederatedTypeGraph::parse(ChunkId::new("d4").unwrap(), &wide_interface(implementers))
            .unwrap();
    let mut coordinates = CoordinateSet::new();
    coordinates.insert(
        GraphQlCoordinate::parse("Node.id").unwrap(),
        PermissionFlags::NONE,
    );
    FederatedAuthorizationPlan::of(&graph, &AnalyzedDocument::new(coordinates, false))
}

#[test]
fn every_owner_of_an_interface_field_shares_one_list_of_the_marks_behind_it() {
    let plan = node_id_plan(40);

    assert_eq!(
        plan.keys()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["gql:alpha:Node.id", "gql:beta:Node.id"]
    );
    assert_eq!(plan.mark_source_count(), 2 + 2 * 40);
}

#[test]
fn the_weight_of_a_plan_grows_linearly_with_the_implementers_of_an_interface() {
    let none = node_id_plan(0).weight();
    let hundred = node_id_plan(100).weight();
    let two_hundred = node_id_plan(200).weight();

    assert!(none > 0);
    assert_eq!(two_hundred - hundred, hundred - none);
    // Each implementer adds two mark sources, each holding its owner name and its key text twice.
    let owner_and_key_bytes = ("alpha".len() + 2 * "gql:alpha:T000.id".len()) * 2;
    assert!((hundred - none) / 100 >= owner_and_key_bytes);
}

#[test]
fn the_weight_counts_the_iam_root_fields_and_the_introspection_keys() {
    let graph = FederatedTypeGraph::parse(ChunkId::new("d4").unwrap(), &wide_interface(1)).unwrap();
    let introspection =
        FederatedAuthorizationPlan::of(&graph, &AnalyzedDocument::new(CoordinateSet::new(), true));
    let refused = FederatedAuthorizationPlan::of(&graph, &AnalyzedDocument::default());

    assert_eq!(refused.mark_source_count(), 0);
    assert!(introspection.weight() > refused.weight());

    let iam = FederatedTypeGraph::parse(ChunkId::new("d5").unwrap(), STUB_AND_IAM).unwrap();
    let mut roles = CoordinateSet::new();
    roles.insert(
        GraphQlCoordinate::parse("Query.roles").unwrap(),
        PermissionFlags::NONE,
    );
    let root = FederatedAuthorizationPlan::of(&iam, &AnalyzedDocument::new(roles, false));
    let empty = FederatedAuthorizationPlan::of(&iam, &AnalyzedDocument::default());

    assert_eq!(root.iam_root_fields(), ["Query.roles"]);
    assert_eq!(root.mark_source_count(), 0);
    assert!(root.weight() > empty.weight());
}

/// The snapshot of [`wide_interface`] of three implementers where `beta` marks `T001.id`
/// sensitive: the user holds both wildcards.
fn wide_snapshot(grants: &[&str]) -> Arc<dyn PolicySnapshot> {
    Arc::new(published_with(
        bare(grants),
        "d4",
        &wide_interface(3),
        |catalogues| {
            super::catalogue_of(catalogues, "beta").push(entry(
                "gql:beta:T001.id",
                None,
                [true, false],
            ));
        },
    ))
}

#[tokio::test]
async fn a_shared_mark_behind_an_interface_still_applies_to_the_key_of_every_owner() {
    let authorizer = federated();
    let document = "{ node { id } }";

    let wildcards = decide_with(
        &authorizer,
        &wide_snapshot(&["gql:alpha:*", "gql:beta:*"]),
        document,
    )
    .await;
    let explicit = decide_with(
        &authorizer,
        &wide_snapshot(&[
            "gql:alpha:*",
            "gql:beta:*",
            "gql:alpha:Node.id",
            "gql:beta:Node.id",
        ]),
        document,
    )
    .await;

    assert_eq!(
        wildcards,
        (
            denied(DecisionReason::PermissionMissing),
            vec![
                "gql:alpha:Node.id".to_owned(),
                "gql:beta:Node.id".to_owned()
            ]
        )
    );
    assert_eq!(explicit, (allowed(), Vec::new()));
}
