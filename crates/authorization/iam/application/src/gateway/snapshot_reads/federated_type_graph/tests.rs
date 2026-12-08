use std::sync::Arc;
use std::time::Duration;

use iam_domain::{
    ChunkId, GqlName, GraphQlCoordinate, PolicyVersion, PublishedSupergraph, ServiceName,
};
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::log::LogRecorder;
use tracing::Level;

use super::{BUILDS_METRIC, FederatedTypeGraph, FederatedTypeGraphCache, LOOKUPS_METRIC};

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../../../../domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

/// The golden supergraph of Story 3.4 that holds every kind of definition.
const EVERY_KIND: &str =
    include_str!("../../../../../domain/src/federation/supergraph/fixtures/every-kind.graphql.txt");

const FIRST: &str = "a1";
const SECOND: &str = "b2";

fn hash(value: &str) -> ChunkId {
    ChunkId::new(value).unwrap()
}

fn snapshot(version: i64, supergraph_hash: &str, text: &str) -> GatewaySnapshot {
    GatewaySnapshot::at(PolicyVersion::new(version).unwrap()).with_supergraph(PublishedSupergraph {
        hash: hash(supergraph_hash),
        text: Arc::from(text),
    })
}

fn graph(text: &str) -> FederatedTypeGraph {
    FederatedTypeGraph::parse(hash(FIRST), text).unwrap()
}

fn coordinate(value: &str) -> GraphQlCoordinate {
    GraphQlCoordinate::parse(value).unwrap()
}

fn type_name(value: &str) -> GqlName {
    GqlName::parse(value).unwrap()
}

fn names(services: &[ServiceName]) -> Vec<&str> {
    services.iter().map(ServiceName::as_str).collect()
}

/// The return type as written and the owners of the field at `at`.
fn field<'a>(graph: &'a FederatedTypeGraph, at: &str) -> (&'a str, Vec<&'a str>) {
    let field = graph.field(&coordinate(at)).unwrap();
    (field.return_type(), names(field.owners()))
}

/// The named type the analyzer sees for the field at `at`.
fn named_return_type(graph: &FederatedTypeGraph, at: &str) -> String {
    graph
        .types()
        .field(&coordinate(at))
        .unwrap()
        .return_type
        .to_string()
}

#[test]
fn the_golden_supergraph_gives_the_return_types_and_owners_of_its_fields() {
    let graph = graph(STUB_AND_IAM);

    assert_eq!(
        field(&graph, "Query.projects"),
        ("[Project!]!", vec!["stub"])
    );
    assert_eq!(named_return_type(&graph, "Query.projects"), "Project");
    assert_eq!(field(&graph, "Project.ownerRole"), ("Role", vec!["stub"]));
    assert_eq!(named_return_type(&graph, "Project.ownerRole"), "Role");
    assert_eq!(field(&graph, "Role.name"), ("String!", vec!["iam"]));
    assert_eq!(field(&graph, "Role.id"), ("ID!", vec!["iam", "stub"]));
    assert_eq!(field(&graph, "Query.roles"), ("[Role!]!", vec!["iam"]));
    assert_eq!(graph.field(&coordinate("Role.missing")), None);
    assert_eq!(graph.types().field_count(), 7);
    assert_eq!(
        names(graph.type_owners(&type_name("Role"))),
        ["iam", "stub"]
    );
    assert_eq!(names(graph.type_owners(&type_name("Project"))), ["stub"]);
    assert_eq!(
        names(graph.type_owners(&type_name("join__Graph"))),
        Vec::<&str>::new()
    );
    assert_eq!(names(graph.subgraphs()), ["iam", "stub"]);
    assert_eq!(graph.hash(), &hash(FIRST));
}

#[test]
fn every_kind_of_definition_gives_possible_types_and_leaves_external_graphs_out() {
    let graph = graph(EVERY_KIND);
    let possible = |abstract_type: &str| -> Vec<String> {
        graph
            .types()
            .possible_types(&type_name(abstract_type))
            .map(ToString::to_string)
            .collect()
    };

    assert_eq!(possible("Node"), ["Invoice", "Project"]);
    assert_eq!(possible("Owner"), ["Team", "User"]);
    assert_eq!(field(&graph, "Project.id"), ("ID!", vec!["stub"]));
    assert_eq!(field(&graph, "Project.budget"), ("Int", vec!["billing"]));
    assert_eq!(field(&graph, "Node.id"), ("ID!", vec!["billing", "stub"]));
    assert_eq!(field(&graph, "Mutation.pay"), ("Boolean", vec!["billing"]));
    assert_eq!(
        field(&graph, "Subscription.projectChanged"),
        ("Project", vec!["stub"])
    );
    assert_eq!(
        field(&graph, "Query.invoices"),
        ("[Invoice!]!", vec!["billing"])
    );
    assert_eq!(
        names(graph.type_owners(&type_name("Owner"))),
        ["billing", "stub"]
    );
    assert!(!graph.types().declares_fields(&type_name("Filter")));
    assert_eq!(
        names(graph.type_owners(&type_name("Filter"))),
        Vec::<&str>::new()
    );
    assert_eq!(names(graph.subgraphs()), ["billing", "stub"]);
}

#[test]
fn fields_share_equal_owner_sets_and_equal_return_types() {
    let graph = graph(STUB_AND_IAM);
    let projects = graph.field(&coordinate("Query.projects")).unwrap();
    let name = graph.field(&coordinate("Project.name")).unwrap();
    let role_name = graph.field(&coordinate("Role.name")).unwrap();

    assert!(std::ptr::eq(projects.owners(), name.owners()));
    assert!(std::ptr::eq(name.return_type(), role_name.return_type()));
}

const THIRD: &str = "c3";

/// The `outcome` of every event of `metric`, in order.
fn outcomes(recorder: &LogRecorder, metric: &str) -> Vec<String> {
    recorder
        .lines()
        .iter()
        .filter(|line| line.field("metric") == Some(metric))
        .filter_map(|line| line.field("outcome").map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn a_snapshot_without_a_supergraph_has_no_type_graph() {
    let cache = FederatedTypeGraphCache::new();

    assert!(
        cache
            .read(&GatewaySnapshot::at(PolicyVersion::new(1).unwrap()))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn the_same_supergraph_hash_is_parsed_once_and_shared() {
    let cache = FederatedTypeGraphCache::new();

    let first = cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    let again = cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    // A later snapshot with the same hash is not parsed again, whatever text it carries.
    let later = cache
        .read(&snapshot(2, FIRST, "not a supergraph"))
        .await
        .unwrap();

    assert!(Arc::ptr_eq(&first, &again));
    assert!(Arc::ptr_eq(&first, &later));
    assert_eq!(names(first.subgraphs()), ["iam", "stub"]);
}

#[tokio::test]
async fn readers_that_run_together_share_one_parse() {
    let (recorder, _guard) = LogRecorder::install();
    let cache = FederatedTypeGraphCache::new();
    let at = snapshot(1, FIRST, STUB_AND_IAM);

    let (one, two, three) = tokio::join!(cache.read(&at), cache.read(&at), cache.read(&at));

    assert!(Arc::ptr_eq(&one.unwrap(), &two.unwrap()));
    assert!(three.is_some());
    assert_eq!(outcomes(&recorder, BUILDS_METRIC), ["built"]);
}

#[tokio::test]
async fn a_parse_goes_on_when_the_reader_that_started_it_is_dropped() {
    let (recorder, _guard) = LogRecorder::install();
    let cache = FederatedTypeGraphCache::new();
    let at = snapshot(1, FIRST, STUB_AND_IAM);

    let dropped = tokio::time::timeout(Duration::ZERO, cache.read(&at)).await;
    let read = cache.read(&at).await;

    assert!(dropped.is_err());
    assert!(read.is_some());
    assert_eq!(outcomes(&recorder, BUILDS_METRIC), ["built"]);
}

#[tokio::test]
async fn a_new_supergraph_hash_does_not_evict_the_previous_graph_and_requests_of_either_never_parse_again()
 {
    let (recorder, _guard) = LogRecorder::install();
    let cache = FederatedTypeGraphCache::new();

    let first = cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    let second = cache.read(&snapshot(2, SECOND, EVERY_KIND)).await.unwrap();
    // A request that still holds the snapshot of the old supergraph, and one of the new.
    let back = cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    let ahead = cache.read(&snapshot(2, SECOND, EVERY_KIND)).await.unwrap();

    assert_eq!(second.hash(), &hash(SECOND));
    assert_eq!(names(second.subgraphs()), ["billing", "stub"]);
    assert!(Arc::ptr_eq(&first, &back));
    assert!(Arc::ptr_eq(&second, &ahead));
    assert_eq!(outcomes(&recorder, BUILDS_METRIC), ["built", "built"]);
}

#[tokio::test]
async fn a_third_hash_pushes_out_the_one_asked_about_least_recently() {
    let cache = FederatedTypeGraphCache::new();

    let first = cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    let second = cache.read(&snapshot(2, SECOND, EVERY_KIND)).await.unwrap();
    // The first hash is asked about again, so the second is the least recent.
    cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    let third = cache.read(&snapshot(3, THIRD, STUB_AND_IAM)).await.unwrap();
    let first_again = cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await.unwrap();
    let second_again = cache.read(&snapshot(2, SECOND, EVERY_KIND)).await.unwrap();

    assert_eq!(third.hash(), &hash(THIRD));
    assert!(Arc::ptr_eq(&first, &first_again));
    assert!(!Arc::ptr_eq(&second, &second_again));
}

#[tokio::test]
async fn a_supergraph_that_does_not_parse_has_no_type_graph_until_another_is_applied() {
    let cache = FederatedTypeGraphCache::new();

    assert!(cache.read(&snapshot(1, FIRST, "type {")).await.is_none());
    assert!(
        cache
            .read(&snapshot(2, FIRST, STUB_AND_IAM))
            .await
            .is_none()
    );

    let next = cache
        .read(&snapshot(3, SECOND, STUB_AND_IAM))
        .await
        .unwrap();
    assert_eq!(next.hash(), &hash(SECOND));
}

#[tokio::test]
async fn a_supergraph_that_does_not_parse_is_logged_once_as_an_error_with_its_hash() {
    let (recorder, _guard) = LogRecorder::install();
    let cache = FederatedTypeGraphCache::new();

    assert!(cache.read(&snapshot(1, FIRST, "type {")).await.is_none());
    assert!(cache.read(&snapshot(2, FIRST, "type {")).await.is_none());

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .filter(|line| line.level == Level::ERROR)
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].field("hash"), Some(FIRST));
    assert!(lines[0].field("error").is_some(), "{lines:?}");
    assert!(
        lines[0]
            .message
            .contains("does not make a federated type graph"),
        "{lines:?}"
    );
    assert_eq!(outcomes(&recorder, BUILDS_METRIC), ["unreadable"]);
}

#[tokio::test]
async fn a_supergraph_that_parses_logs_no_error_and_counts_one_build() {
    let (recorder, _guard) = LogRecorder::install();

    assert!(
        FederatedTypeGraphCache::new()
            .read(&snapshot(1, FIRST, STUB_AND_IAM))
            .await
            .is_some()
    );

    assert!(
        recorder
            .lines()
            .iter()
            .all(|line| line.level == Level::INFO && line.target == "metrics"),
        "{:?}",
        recorder.lines()
    );
    assert_eq!(outcomes(&recorder, BUILDS_METRIC), ["built"]);
}

#[tokio::test]
async fn every_lookup_counts_as_a_hit_or_a_miss() {
    let (recorder, _guard) = LogRecorder::install();
    let cache = FederatedTypeGraphCache::new();

    cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await;
    cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await;
    cache.read(&snapshot(2, SECOND, EVERY_KIND)).await;
    cache.read(&snapshot(1, FIRST, STUB_AND_IAM)).await;
    cache
        .read(&GatewaySnapshot::at(PolicyVersion::new(3).unwrap()))
        .await;

    assert_eq!(
        outcomes(&recorder, LOOKUPS_METRIC),
        ["miss", "hit", "miss", "hit"]
    );
}
