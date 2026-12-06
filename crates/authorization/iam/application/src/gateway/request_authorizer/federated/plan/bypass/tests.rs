use std::sync::Arc;

use iam_domain::{
    ChunkId, DocumentLimits, GraphQlDocumentAnalyzer as _, PolicySnapshot, PolicyVersion,
    PublishedSupergraph, ServiceName, SubgraphBinding, SubgraphPath, UpstreamId,
};
use rstest::rstest;
use test_support::gateway_snapshot::GatewaySnapshot;

use super::{BypassOwner, BypassTarget};
use crate::gateway::request_authorizer::federated::FederatedAuthorizationPlan;
use crate::gateway::snapshot_reads::FederatedTypeGraph;
use crate::graphql::AsyncGraphQlDocumentAnalyzer;

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../../../../../../domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

/// A supergraph of `alpha`, `beta` and `iam` with a type of `alpha` alone, a field of two owners,
/// fields that carry federation hints, interfaces whose possible types belong to one or to two
/// graphs, types without an owner, a mutation and a subscription.
const ALPHA_BETA: &str = r#"schema
  @link(url: "https://specs.apollo.dev/link/v1.0")
  @link(url: "https://specs.apollo.dev/join/v0.3", for: EXECUTION)
{
  query: Query
  mutation: Mutation
  subscription: Subscription
}

directive @join__field(graph: join__Graph, requires: join__FieldSet, provides: join__FieldSet, type: String, external: Boolean, override: String, usedOverridden: Boolean) repeatable on FIELD_DEFINITION | INPUT_FIELD_DEFINITION

directive @join__graph(name: String!, url: String!) on ENUM_VALUE

directive @join__implements(graph: join__Graph!, interface: String!) repeatable on OBJECT | INTERFACE

directive @join__type(graph: join__Graph!, key: join__FieldSet, extension: Boolean! = false, resolvable: Boolean! = true, isInterfaceObject: Boolean! = false) repeatable on OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT | SCALAR

scalar join__FieldSet

enum join__Graph {
  ALPHA @join__graph(name: "alpha", url: "http://alpha:8080/graphql")
  BETA @join__graph(name: "beta", url: "http://beta:8080/graphql")
  IAM @join__graph(name: "iam", url: "http://app:8080/graphql")
}

type Query @join__type(graph: ALPHA) @join__type(graph: BETA) @join__type(graph: IAM) {
  items: [Item!]! @join__field(graph: ALPHA)
  shared: Item @join__field(graph: ALPHA) @join__field(graph: BETA)
  provided: Item @join__field(graph: ALPHA, provides: "label")
  node: Node @join__field(graph: ALPHA)
  mixed: Mixed @join__field(graph: ALPHA)
  orphan: Orphan @join__field(graph: ALPHA)
  lost: Lost @join__field(graph: ALPHA)
  version: String @join__field(graph: ALPHA)
  whoami: String @join__field(graph: IAM)
}

type Mutation @join__type(graph: ALPHA) @join__type(graph: BETA) {
  rename(name: String!): Item @join__field(graph: ALPHA)
}

type Subscription @join__type(graph: ALPHA) {
  itemAdded: Item @join__field(graph: ALPHA)
}

type Item @join__type(graph: ALPHA, key: "id") {
  id: ID!
  label: String
  total: Int @join__field(graph: ALPHA, requires: "label")
  moved: String @join__field(graph: ALPHA, override: "beta")
}

interface Node @join__type(graph: ALPHA) {
  id: ID!
}

type Leaf implements Node @join__type(graph: ALPHA) @join__implements(graph: ALPHA, interface: "Node") {
  id: ID!
}

interface Mixed @join__type(graph: ALPHA) {
  id: ID!
}

type Mine implements Mixed @join__type(graph: ALPHA) @join__implements(graph: ALPHA, interface: "Mixed") {
  id: ID!
}

type Theirs implements Mixed @join__type(graph: BETA) @join__implements(graph: BETA, interface: "Mixed") {
  id: ID!
}

type Orphan {
  name: String @join__field(graph: ALPHA)
}

type Lost {
  name: String
}
"#;

const STUB_HASH: &str = "c3";
const ALPHA_HASH: &str = "e5";

const STUB_UPSTREAM: &str = "019a0000-0000-7000-8000-000000000085";

fn graph(hash: &str, text: &str) -> FederatedTypeGraph {
    FederatedTypeGraph::parse(ChunkId::new(hash).unwrap(), text).unwrap()
}

/// The plan of `document` over the supergraph `text` whose hash is `hash`.
fn plan_over(hash: &str, text: &str, document: &str) -> FederatedAuthorizationPlan {
    let graph = graph(hash, text);
    let analyzed = AsyncGraphQlDocumentAnalyzer
        .analyze(document, None, graph.types(), &DocumentLimits::default())
        .unwrap();
    FederatedAuthorizationPlan::of(&graph, &analyzed)
}

fn stub_plan(document: &str) -> FederatedAuthorizationPlan {
    plan_over(STUB_HASH, STUB_AND_IAM, document)
}

fn alpha_plan(document: &str) -> FederatedAuthorizationPlan {
    plan_over(ALPHA_HASH, ALPHA_BETA, document)
}

fn owner(plan: &FederatedAuthorizationPlan) -> Option<&str> {
    plan.bypass_owner().map(ServiceName::as_str)
}

fn binding(path: &str) -> SubgraphBinding {
    SubgraphBinding {
        upstream_id: UpstreamId::parse(STUB_UPSTREAM).unwrap(),
        path: SubgraphPath::new(path).unwrap(),
    }
}

/// A snapshot that holds the supergraph `text` under `hash` and binds the graphs of `bindings`.
fn snapshot(hash: &str, text: &str, bindings: &[(&str, &str)]) -> Arc<dyn PolicySnapshot> {
    let published =
        GatewaySnapshot::at(PolicyVersion::new(9).unwrap()).with_supergraph(PublishedSupergraph {
            hash: ChunkId::new(hash).unwrap(),
            text: Arc::from(text),
        });
    Arc::new(bindings.iter().fold(published, |snapshot, (graph, path)| {
        snapshot.with_subgraph_binding(graph, binding(path))
    }))
}

fn stub_snapshot(bindings: &[(&str, &str)]) -> Arc<dyn PolicySnapshot> {
    snapshot(STUB_HASH, STUB_AND_IAM, bindings)
}

#[test]
fn an_operation_of_the_bound_stub_alone_bypasses_the_router_to_its_upstream_and_path() {
    let plan = stub_plan("{ projects { id name } }");

    assert!(!plan.is_refused());
    assert_eq!(owner(&plan), Some("stub"));
    assert_eq!(
        plan.bypass_target(stub_snapshot(&[("STUB", "/graphql")]).as_ref()),
        Some(BypassTarget {
            owner: ServiceName::new("stub").unwrap(),
            binding: binding("/graphql"),
        })
    );
}

#[rstest]
#[case::entity_of_another_subgraph("{ projects { name ownerRole { name } } }")]
#[case::field_of_two_owners("{ projects { ownerRole { id } } }")]
#[case::introspection("{ __schema { queryType { name } } }")]
#[case::introspection_beside_stub_fields(r#"{ projects { id } __type(name: "Project") { name } }"#)]
#[case::iam_root_field("{ roles { id name } }")]
fn an_operation_the_stub_cannot_answer_alone_keeps_the_router(#[case] document: &str) {
    let plan = stub_plan(document);

    assert!(!plan.is_refused());
    assert_eq!(owner(&plan), None);
    assert_eq!(
        plan.bypass_target(stub_snapshot(&[("STUB", "/graphql"), ("IAM", "/graphql")]).as_ref()),
        None
    );
}

#[test]
fn an_unbound_owner_has_no_bypass_target() {
    let plan = stub_plan("{ projects { id name } }");

    assert_eq!(owner(&plan), Some("stub"));
    assert_eq!(plan.bypass_target(stub_snapshot(&[]).as_ref()), None);
    assert_eq!(
        plan.bypass_target(stub_snapshot(&[("IAM", "/graphql")]).as_ref()),
        None
    );
}

#[test]
fn the_binding_is_read_from_every_snapshot_and_never_kept_with_the_plan() {
    let plan = stub_plan("{ projects { id name } }");

    let first = plan.bypass_target(stub_snapshot(&[("STUB", "/graphql")]).as_ref());
    let moved = plan.bypass_target(stub_snapshot(&[("STUB", "/v2/graphql")]).as_ref());
    let unbound = plan.bypass_target(stub_snapshot(&[]).as_ref());

    assert_eq!(
        first.map(|target| target.binding),
        Some(binding("/graphql"))
    );
    assert_eq!(
        moved.map(|target| target.binding),
        Some(binding("/v2/graphql"))
    );
    assert_eq!(unbound, None);
}

#[test]
fn a_snapshot_of_another_supergraph_or_of_none_gives_no_bypass_target() {
    let plan = stub_plan("{ projects { id name } }");
    let other = snapshot("d4", STUB_AND_IAM, &[("STUB", "/graphql")]);
    let bare: Arc<dyn PolicySnapshot> = Arc::new(
        GatewaySnapshot::at(PolicyVersion::new(9).unwrap())
            .with_subgraph_binding("STUB", binding("/graphql")),
    );

    assert_eq!(owner(&plan), Some("stub"));
    assert_eq!(plan.bypass_target(other.as_ref()), None);
    assert_eq!(plan.bypass_target(bare.as_ref()), None);
}

#[rstest]
#[case::nested_fields_of_its_entity("{ items { id label } }")]
#[case::typename_excepted("{ version items { __typename id } }")]
#[case::leaf_root_field("{ version }")]
#[case::mutation(r#"mutation { rename(name: "x") { id } }"#)]
#[case::interface_of_its_types_alone("{ node { id ... on Leaf { id } } }")]
fn an_operation_of_one_graph_alone_is_bypassable(#[case] document: &str) {
    let plan = alpha_plan(document);

    assert_eq!(owner(&plan), Some("alpha"));
    assert_eq!(
        plan.bypass_target(snapshot(ALPHA_HASH, ALPHA_BETA, &[("ALPHA", "/graphql")]).as_ref()),
        Some(BypassTarget {
            owner: ServiceName::new("alpha").unwrap(),
            binding: binding("/graphql"),
        })
    );
}

#[rstest]
#[case::subscription("subscription { itemAdded { id } }")]
#[case::field_of_two_owners("{ shared { id } }")]
#[case::provides("{ provided { id } }")]
#[case::requires("{ items { total } }")]
#[case::override_("{ items { moved } }")]
#[case::possible_type_of_another_graph("{ mixed { id } }")]
#[case::returned_type_without_owner("{ orphan { name } }")]
#[case::iam_root_field("{ whoami }")]
#[case::two_owners_across_root_fields("{ version whoami }")]
#[case::refused_plan("{ lost { name } }")]
fn an_operation_that_may_need_the_router_has_no_bypass_owner(#[case] document: &str) {
    let plan = alpha_plan(document);

    assert_eq!(owner(&plan), None);
    assert_eq!(
        plan.bypass_target(
            snapshot(
                ALPHA_HASH,
                ALPHA_BETA,
                &[
                    ("ALPHA", "/graphql"),
                    ("BETA", "/graphql"),
                    ("IAM", "/graphql")
                ]
            )
            .as_ref()
        ),
        None
    );
}

#[test]
fn the_bypass_owner_weighs_its_owner_graph_value_and_supergraph_hash() {
    let graph = graph(STUB_HASH, STUB_AND_IAM);
    let analyzed = AsyncGraphQlDocumentAnalyzer
        .analyze(
            "{ projects { id } }",
            None,
            graph.types(),
            &DocumentLimits::default(),
        )
        .unwrap();
    let bypass = BypassOwner::of(&graph, &analyzed).unwrap();
    let plan = FederatedAuthorizationPlan::of(&graph, &analyzed);

    assert_eq!(
        bypass.weight(),
        size_of::<BypassOwner>() + "stub".len() + "STUB".len() + STUB_HASH.len()
    );
    assert!(plan.weight() > bypass.weight());
}
