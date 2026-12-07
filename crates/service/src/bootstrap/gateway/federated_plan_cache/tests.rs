use std::sync::Arc;

use iam_application::{
    FederatedAuthorizationPlan, FederatedPlanCache as _, FederatedTypeGraph, GraphQlOperation,
};
use std::fmt::Write as _;

use iam_domain::{AnalyzedDocument, ChunkId, CoordinateSet, GraphQlCoordinate, PermissionFlags};
use tracing::subscriber::with_default;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

use super::{
    DEFAULT_BUDGET_BYTES, DEFAULT_CAPACITY, EVICTIONS_METRIC, LOOKUPS_METRIC,
    MokaFederatedPlanCache,
};
use crate::bootstrap::gateway::metrics::{Metrics, Plane};

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../../../../authorization/iam/domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

fn hash(value: &str) -> ChunkId {
    ChunkId::new(value).unwrap()
}

fn plan() -> Arc<FederatedAuthorizationPlan> {
    let graph = FederatedTypeGraph::parse(hash("a1"), STUB_AND_IAM).unwrap();
    Arc::new(FederatedAuthorizationPlan::of(
        &graph,
        &AnalyzedDocument::default(),
    ))
}

fn operation(document: &str, name: Option<&str>) -> GraphQlOperation {
    GraphQlOperation {
        document: document.to_owned(),
        operation_name: name.map(str::to_owned),
    }
}

/// The value of the series `series` in the Prometheus text `text`; 0 when it has none.
fn value_of(text: &str, series: &str) -> u64 {
    text.lines()
        .find_map(|line| line.strip_prefix(series)?.strip_prefix(' '))
        .map_or(0, |value| value.parse().unwrap())
}

/// Runs `work` with the metric events it emits folded into a fresh registry, and returns the
/// rendered text of the gateway's metrics.
fn measured(work: impl FnOnce()) -> String {
    let metrics = Arc::new(Metrics::new());
    with_default(Registry::default().with(metrics.layer()), work);
    metrics.render(Plane::Gateway)
}

#[test]
fn the_default_capacity_is_ten_thousand_plans() {
    assert_eq!(DEFAULT_CAPACITY, 10_000);
}

#[test]
fn a_stored_plan_is_found_under_its_operation_and_supergraph() {
    let cache = MokaFederatedPlanCache::new(DEFAULT_CAPACITY);
    let operations = [operation("{ projects { name } }", None)];
    let stored = plan();

    let before = cache.get(&operations, &hash("a1"));
    cache.insert(&operations, &hash("a1"), Arc::clone(&stored));
    let after = cache.get(&operations, &hash("a1")).unwrap();

    assert!(before.is_none());
    assert!(Arc::ptr_eq(&after, &stored));
    assert_eq!(cache.entry_count(), 1);
}

#[test]
fn another_supergraph_hash_never_reads_the_plan_of_the_old_one() {
    let cache = MokaFederatedPlanCache::new(DEFAULT_CAPACITY);
    let operations = [operation("{ projects { name } }", None)];
    cache.insert(&operations, &hash("a1"), plan());

    assert!(cache.get(&operations, &hash("a2")).is_none());
}

#[test]
fn the_document_the_operation_name_and_the_split_of_a_batch_are_all_in_the_key() {
    let cache = MokaFederatedPlanCache::new(DEFAULT_CAPACITY);
    let stored = [operation("{ a }", Some("A"))];
    cache.insert(&stored, &hash("a1"), plan());

    for other in [
        vec![operation("{ a }", None)],
        vec![operation("{ a }", Some(""))],
        vec![operation("{ a }", Some("B"))],
        vec![operation("{ b }", Some("A"))],
        vec![operation("{ a }", Some("A")), operation("{ a }", Some("A"))],
        vec![operation("{ a", None), operation(" }", Some("A"))],
    ] {
        assert!(cache.get(&other, &hash("a1")).is_none(), "{other:?}");
    }
    assert!(cache.get(&stored, &hash("a1")).is_some());
}

/// A batch of two documents and one document that holds both, joined by the bytes a fixed
/// length prefix would write, hash the same unless every prefix is the real length.
#[test]
fn every_length_prefix_of_the_key_is_the_real_length() {
    for fill in ['\u{0}', '\u{1}'] {
        let cache = MokaFederatedPlanCache::new(DEFAULT_CAPACITY);
        let stored = [operation("a", None), operation("b", None)];
        cache.insert(&stored, &hash("a1"), plan());
        let joined = format!("a\u{0}{}b", fill.to_string().repeat(8));

        let other = [operation(&joined, None)];

        assert!(cache.get(&other, &hash("a1")).is_none(), "{fill:?}");
        assert!(cache.get(&stored, &hash("a1")).is_some(), "{fill:?}");
    }
}

#[test]
fn every_lookup_counts_as_a_hit_or_a_miss() {
    let cache = MokaFederatedPlanCache::new(DEFAULT_CAPACITY);
    let operations = [operation("{ projects { name } }", None)];

    let text = measured(|| {
        cache.get(&operations, &hash("a1"));
        cache.insert(&operations, &hash("a1"), plan());
        cache.get(&operations, &hash("a1"));
        cache.get(&operations, &hash("a1"));
    });

    assert_eq!(
        value_of(&text, &format!("{LOOKUPS_METRIC}{{outcome=\"miss\"}}")),
        1
    );
    assert_eq!(
        value_of(&text, &format!("{LOOKUPS_METRIC}{{outcome=\"hit\"}}")),
        2
    );
    assert_eq!(value_of(&text, EVICTIONS_METRIC), 0);
}

#[test]
fn a_cache_at_its_capacity_keeps_its_size_and_counts_every_eviction() {
    let cache = MokaFederatedPlanCache::new(3);

    let text = measured(|| {
        for index in 0..10 {
            let operations = [operation(
                &format!("{{ projects {{ n{index}: name }} }}"),
                None,
            )];
            cache.insert(&operations, &hash("a1"), plan());
            assert!(cache.entry_count() <= 3);
        }
        assert_eq!(cache.entry_count(), 3);
    });

    assert_eq!(value_of(&text, EVICTIONS_METRIC), 7);
}

#[test]
fn a_replaced_plan_is_no_eviction() {
    let cache = MokaFederatedPlanCache::new(3);
    let operations = [operation("{ projects { name } }", None)];

    let text = measured(|| {
        cache.insert(&operations, &hash("a1"), plan());
        cache.insert(&operations, &hash("a1"), plan());
        assert_eq!(cache.entry_count(), 1);
    });

    assert_eq!(value_of(&text, EVICTIONS_METRIC), 0);
}

#[test]
fn the_least_recently_used_plan_leaves_first() {
    let cache = MokaFederatedPlanCache::new(2);
    let first = [operation("{ projects { id } }", None)];
    let second = [operation("{ projects { name } }", None)];
    let third = [operation("{ projects { secret } }", None)];
    cache.insert(&first, &hash("a1"), plan());
    cache.insert(&second, &hash("a1"), plan());
    assert_eq!(cache.entry_count(), 2);
    assert!(cache.get(&first, &hash("a1")).is_some());
    assert_eq!(cache.entry_count(), 2);

    cache.insert(&third, &hash("a1"), plan());
    assert_eq!(cache.entry_count(), 2);

    assert!(cache.get(&first, &hash("a1")).is_some());
    assert!(cache.get(&second, &hash("a1")).is_none());
    assert!(cache.get(&third, &hash("a1")).is_some());
}

/// A supergraph of the subgraphs `s000`, `s001`, … that all own the interface `Node` and its
/// `implementers` object types, so that a plan of `Node.id` is heavy.
fn wide_interface(subgraphs: usize, implementers: usize) -> String {
    let mut sdl = String::from(
        "schema @link(url: \"https://specs.apollo.dev/link/v1.0\") \
         @link(url: \"https://specs.apollo.dev/join/v0.3\", for: EXECUTION) { query: Query }\n\
         directive @join__field(graph: join__Graph, requires: join__FieldSet, provides: join__FieldSet, type: String, external: Boolean, override: String, usedOverridden: Boolean) repeatable on FIELD_DEFINITION | INPUT_FIELD_DEFINITION\n\
         directive @join__graph(name: String!, url: String!) on ENUM_VALUE\n\
         directive @join__implements(graph: join__Graph!, interface: String!) repeatable on OBJECT | INTERFACE\n\
         directive @join__type(graph: join__Graph!, key: join__FieldSet, extension: Boolean! = false, resolvable: Boolean! = true, isInterfaceObject: Boolean! = false) repeatable on OBJECT | INTERFACE | UNION | ENUM | INPUT_OBJECT | SCALAR\n\
         directive @link(url: String, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA\n\
         scalar join__FieldSet\nscalar link__Import\nenum link__Purpose { SECURITY EXECUTION }\n",
    );
    let graphs: Vec<String> = (0..subgraphs).map(|index| format!("S{index:03}")).collect();
    sdl.push_str("enum join__Graph {\n");
    for graph in &graphs {
        let name = graph.to_lowercase();
        writeln!(
            sdl,
            "  {graph} @join__graph(name: \"{name}\", url: \"http://{name}:8080/graphql\")"
        )
        .unwrap();
    }
    sdl.push_str("}\n");
    let owned = |sdl: &mut String| {
        for graph in &graphs {
            write!(sdl, " @join__type(graph: {graph})").unwrap();
        }
    };
    sdl.push_str("interface Node");
    owned(&mut sdl);
    sdl.push_str(" { id: ID! }\ntype Query");
    owned(&mut sdl);
    sdl.push_str(" { node: Node }\n");
    for index in 0..implementers {
        write!(sdl, "type T{index:03} implements Node").unwrap();
        owned(&mut sdl);
        for graph in &graphs {
            write!(
                sdl,
                " @join__implements(graph: {graph}, interface: \"Node\")"
            )
            .unwrap();
        }
        sdl.push_str(" { id: ID! }\n");
    }
    sdl
}

/// The plan of `Node.id` over [`wide_interface`].
fn heavy_plan(subgraphs: usize, implementers: usize) -> Arc<FederatedAuthorizationPlan> {
    let graph =
        FederatedTypeGraph::parse(hash("d4"), &wide_interface(subgraphs, implementers)).unwrap();
    let mut coordinates = CoordinateSet::new();
    coordinates.insert(
        GraphQlCoordinate::parse("Node.id").unwrap(),
        PermissionFlags::NONE,
    );
    Arc::new(FederatedAuthorizationPlan::of(
        &graph,
        &AnalyzedDocument::new(coordinates, false),
    ))
}

#[test]
fn the_default_budget_is_sixty_four_mebibytes() {
    assert_eq!(DEFAULT_BUDGET_BYTES, 64 * 1024 * 1024);
}

#[test]
fn heavy_plans_are_bounded_by_the_byte_budget_before_the_entry_count() {
    let plan = heavy_plan(8, 60);
    let weight = u64::try_from(plan.weight()).unwrap();
    assert!(weight > 10_000, "{weight}");
    let budget = (3 * weight).next_multiple_of(1_000);
    let cache = MokaFederatedPlanCache::with_budget(1_000, budget);

    let text = measured(|| {
        for index in 0..10 {
            let operations = [operation(&format!("{{ node {{ n{index}: id }} }}"), None)];
            cache.insert(&operations, &hash("d4"), Arc::clone(&plan));
            assert!(cache.weighted_size() <= budget);
        }
        assert_eq!(cache.entry_count(), 3);
        assert!(
            cache.weighted_size() >= 3 * weight,
            "{}",
            cache.weighted_size()
        );
    });

    assert_eq!(value_of(&text, EVICTIONS_METRIC), 7);
}

#[test]
fn a_plan_heavier_than_the_whole_budget_is_never_kept_and_counts_as_an_eviction() {
    let plan = heavy_plan(8, 60);
    let weight = u64::try_from(plan.weight()).unwrap();
    let cache = MokaFederatedPlanCache::with_budget(1_000, weight / 2);
    let operations = [operation("{ node { id } }", None)];

    let text = measured(|| {
        cache.insert(&operations, &hash("d4"), plan);
        assert_eq!(cache.entry_count(), 0);
    });

    assert!(cache.get(&operations, &hash("d4")).is_none());
    assert_eq!(value_of(&text, EVICTIONS_METRIC), 1);
}

#[test]
fn light_plans_are_bounded_by_the_entry_count_within_the_budget() {
    let cache = MokaFederatedPlanCache::with_budget(5, DEFAULT_BUDGET_BYTES);

    for index in 0..20 {
        let operations = [operation(
            &format!("{{ projects {{ n{index}: name }} }}"),
            None,
        )];
        cache.insert(&operations, &hash("a1"), plan());
    }

    assert_eq!(cache.entry_count(), 5);
    assert!(cache.weighted_size() <= DEFAULT_BUDGET_BYTES);
}
