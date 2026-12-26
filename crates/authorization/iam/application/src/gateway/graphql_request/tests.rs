use crate::log_fixtures::entries;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iam_domain::{
    ChunkId, DecisionReason, DocumentCache, GqlName, GraphQlCoordinate, GraphQlField,
    GraphQlTypeGraph, LogEpoch, PermissionFlags, PolicyDigestValue, PolicyEpoch, PolicyVersion,
    RelayEpoch, ServiceCatalog, ServiceName,
};
use test_support::log::LogRecorder;
use test_support::policy_epoch::seeded_policy_epoch;
use tokio::time::Instant;

use crate::document_cache_fixtures::MapDocumentCache;
use crate::gateway::snapshot_reads::FederatedTypeGraph;

use super::{
    Analysis, BLOCKING_THRESHOLD_BYTES, GraphQlOperation, GraphQlRequestAnalyzer, PRUNE_ABOVE,
    ParseBudget, ParseBudgetSettings, ParseObserver, ParseSite, Window, ratio, spend,
};

fn service() -> ServiceName {
    ServiceName::new("orders").unwrap()
}

fn catalog() -> ServiceCatalog {
    catalog_at(seeded_policy_epoch())
}

fn catalog_at(epoch: PolicyEpoch) -> ServiceCatalog {
    let field = |coordinate: &str, return_type: &str| {
        (
            GraphQlCoordinate::parse(coordinate).unwrap(),
            GraphQlField {
                return_type: GqlName::parse(return_type).unwrap(),
                flags: PermissionFlags::NONE,
            },
        )
    };
    let graph = GraphQlTypeGraph::new(
        [
            field("Query.orders", "Order"),
            field("Order.id", "ID"),
            field("Order.total", "Int"),
        ],
        [],
    )
    .unwrap();
    ServiceCatalog::new(service(), epoch, Vec::new(), vec![graph])
}

fn operation(document: &str) -> GraphQlOperation {
    GraphQlOperation {
        document: document.to_owned(),
        operation_name: None,
    }
}

/// A document of `Query.orders` that no other document of the same `number` equals.
fn distinct(number: u32) -> GraphQlOperation {
    operation(&format!("query Q{number} {{ orders {{ id }} }}"))
}

#[derive(Debug, Default)]
struct Sites {
    seen: Mutex<Vec<(ParseSite, Option<String>)>>,
}

impl ParseObserver for Sites {
    fn parsed(&self, site: ParseSite, _bytes: usize) {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((site, std::thread::current().name().map(str::to_owned)));
    }
}

fn analyzer(cache: &Arc<MapDocumentCache>) -> GraphQlRequestAnalyzer {
    let cache: Arc<dyn DocumentCache> = Arc::<MapDocumentCache>::clone(cache);
    GraphQlRequestAnalyzer::new(cache, ParseBudgetSettings::default())
}

#[tokio::test]
async fn the_coordinates_of_every_operation_of_a_batch_are_merged() {
    let analyzer = analyzer(&Arc::default());

    let analysis = analyzer
        .analyze(
            &catalog(),
            "subject",
            &[
                operation("{ orders { id } }"),
                operation("{ orders { total } }"),
            ],
        )
        .await;

    let Analysis::Analyzed(document) = analysis else {
        panic!("not analysed: {analysis:?}");
    };
    for coordinate in ["Order.id", "Order.total"] {
        assert!(
            document
                .coordinates()
                .contains(&GraphQlCoordinate::parse(coordinate).unwrap()),
            "{coordinate} missing"
        );
    }
}

#[tokio::test]
async fn a_request_without_operations_is_malformed() {
    let analysis = analyzer(&Arc::default())
        .analyze(&catalog(), "subject", &[])
        .await;

    assert_eq!(
        analysis,
        Analysis::Refused(DecisionReason::MalformedOperation)
    );
}

#[tokio::test]
async fn a_document_without_a_coordinate_is_malformed() {
    let analysis = analyzer(&Arc::default())
        .analyze(&catalog(), "subject", &[operation("{ __typename }")])
        .await;

    assert_eq!(
        analysis,
        Analysis::Refused(DecisionReason::MalformedOperation)
    );
}

#[tokio::test]
async fn a_field_that_no_version_has_is_an_unknown_operation() {
    let analysis = analyzer(&Arc::default())
        .analyze(&catalog(), "subject", &[operation("{ invoices { id } }")])
        .await;

    assert_eq!(
        analysis,
        Analysis::Refused(DecisionReason::UnknownOperation)
    );
}

#[tokio::test]
async fn an_introspection_query_is_analysed_as_an_introspection() {
    let analysis = analyzer(&Arc::default())
        .analyze(
            &catalog(),
            "subject",
            &[operation("{ __schema { queryType { name } } }")],
        )
        .await;

    let Analysis::Analyzed(document) = analysis else {
        panic!("not analysed: {analysis:?}");
    };
    assert!(document.introspection());
}

#[tokio::test]
async fn a_document_that_was_analysed_is_served_from_the_cache() {
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);
    let same = [operation("{ orders { id } }")];

    let first = analyzer.analyze(&catalog(), "subject", &same).await;
    let second = analyzer.analyze(&catalog(), "subject", &same).await;

    assert_eq!(first, second);
    assert_eq!(cache.len(), 1);
}

/// The seeded epoch with the log epoch and the digest given: the version stays 0.
fn epoch_with(log_epoch: i64, digest_byte: u8) -> PolicyEpoch {
    PolicyEpoch::new(
        PolicyVersion::new(0).unwrap(),
        PolicyDigestValue::from_bytes([digest_byte; PolicyDigestValue::LENGTH]),
        LogEpoch::new(log_epoch).unwrap(),
        RelayEpoch::ZERO,
        0,
    )
    .unwrap()
}

#[tokio::test]
async fn a_version_that_comes_back_in_another_log_epoch_or_with_another_digest_is_analysed_again() {
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);
    let same = [operation("{ orders { id } }")];

    analyzer
        .analyze(&catalog_at(epoch_with(1, 0)), "subject", &same)
        .await;
    analyzer
        .analyze(&catalog_at(epoch_with(1, 0)), "subject", &same)
        .await;
    assert_eq!(cache.len(), 1);
    analyzer
        .analyze(&catalog_at(epoch_with(2, 0)), "subject", &same)
        .await;
    assert_eq!(cache.len(), 2);
    analyzer
        .analyze(&catalog_at(epoch_with(2, 9)), "subject", &same)
        .await;
    assert_eq!(cache.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn the_twenty_first_uncached_document_of_a_second_is_rate_limited_and_cached_ones_are_served()
{
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);
    for number in 0..20 {
        let analysis = analyzer
            .analyze(&catalog(), "subject", &[distinct(number)])
            .await;
        assert!(matches!(analysis, Analysis::Analyzed(_)), "{number}");
    }

    let over = analyzer
        .analyze(&catalog(), "subject", &[distinct(20)])
        .await;
    let cached = analyzer
        .analyze(&catalog(), "subject", &[distinct(0)])
        .await;
    let other = analyzer
        .analyze(&catalog(), "another", &[distinct(21)])
        .await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let later = analyzer
        .analyze(&catalog(), "subject", &[distinct(20)])
        .await;

    assert_eq!(over, Analysis::RateLimited);
    assert!(matches!(cached, Analysis::Analyzed(_)));
    assert!(matches!(other, Analysis::Analyzed(_)));
    assert!(matches!(later, Analysis::Analyzed(_)));
}

#[tokio::test(start_paused = true)]
async fn the_bytes_a_subject_has_parsed_in_a_second_are_bounded() {
    let budget = ParseBudget::new(ParseBudgetSettings {
        misses_per_second: 100,
        bytes_per_second: 1_000,
    });

    assert!(budget.charge("subject", 600));
    assert!(!budget.charge("subject", 600));
    assert!(budget.charge("subject", 400));
    assert!(budget.charge("another", 1_000));
}

#[tokio::test]
async fn a_document_above_the_threshold_is_parsed_on_the_blocking_pool_and_a_small_one_inline() {
    let sites = Arc::new(Sites::default());
    let analyzer = analyzer(&Arc::default()).with_observer(Arc::<Sites>::clone(&sites));
    let padding = " ".repeat(BLOCKING_THRESHOLD_BYTES * 5);
    let large = operation(&format!("{{ orders {{ id }} }}{padding}"));

    let large = analyzer.analyze(&catalog(), "subject", &[large]).await;
    let small = analyzer
        .analyze(&catalog(), "subject", &[operation("{ orders { id } }")])
        .await;

    assert!(matches!(large, Analysis::Analyzed(_)));
    assert!(matches!(small, Analysis::Analyzed(_)));
    let seen = sites.seen.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        seen.iter().map(|(site, _)| *site).collect::<Vec<_>>(),
        [ParseSite::BlockingPool, ParseSite::Worker]
    );
    assert_ne!(seen[0].1, seen[1].1);
}

#[test]
fn the_hit_ratio_scales_down_with_its_counters() {
    assert!((ratio(1, 2) - 0.5).abs() < f64::EPSILON);
    assert!(ratio(0, 0).abs() < f64::EPSILON);
    assert!((ratio(u64::MAX / 2, u64::MAX) - 0.5).abs() < 0.001);
}

/// An observer whose parse panics, so that the blocking task ends without an answer.
#[derive(Debug)]
struct Panicking;

impl ParseObserver for Panicking {
    fn parsed(&self, _site: ParseSite, _bytes: usize) {
        panic!("the parse of this document fails");
    }
}

#[tokio::test]
async fn a_blocking_parse_that_does_not_finish_is_unavailable() {
    let analyzer = analyzer(&Arc::default()).with_observer(Arc::new(Panicking));
    let padding = " ".repeat(BLOCKING_THRESHOLD_BYTES * 2);
    let large = operation(&format!("{{ orders {{ id }} }}{padding}"));

    let analysis = analyzer.analyze(&catalog(), "subject", &[large]).await;

    assert_eq!(analysis, Analysis::Unavailable);
}

#[tokio::test]
async fn every_lookup_emits_the_hit_ratio_of_the_document_cache() {
    let (recorder, _guard) = LogRecorder::install();
    let analyzer = analyzer(&Arc::default());
    let same = [operation("{ orders { id } }")];

    analyzer.analyze(&catalog(), "subject", &same).await;
    analyzer.analyze(&catalog(), "subject", &same).await;

    let ratios: Vec<Option<String>> = recorder
        .lines()
        .iter()
        .filter(|line| line.field("metric") == Some("graphql_document_cache_hit_ratio"))
        .map(|line| line.field("value").map(str::to_owned))
        .collect();
    assert_eq!(ratios, [Some("0.0".to_owned()), Some("0.5".to_owned())]);
}

#[tokio::test]
async fn the_windows_that_have_ended_are_dropped_once_there_are_too_many() {
    let now = Instant::now();
    let mut windows: HashMap<String, Window> = (0..PRUNE_ABOVE)
        .map(|number| (format!("subject-{number}"), Window::opened(now)))
        .collect();
    let settings = ParseBudgetSettings::default();

    let charged = spend(
        &mut windows,
        settings,
        ("newcomer", 10),
        now + Duration::from_secs(2),
    );

    assert!(charged);
    assert_eq!(windows.len(), 1);
}

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str =
    include_str!("../../../../domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt");

/// A supergraph of every kind of type, with a subscription root.
const EVERY_KIND: &str =
    include_str!("../../../../domain/src/federation/supergraph/fixtures/every-kind.graphql.txt");

/// The analysis schema of a federated route over the golden supergraph with the hash `hash`.
fn supergraph(hash: &str) -> super::AnalysisSchema {
    supergraph_of(hash, STUB_AND_IAM)
}

/// The analysis schema of a federated route over the supergraph `sdl` with the hash `hash`.
fn supergraph_of(hash: &str, sdl: &str) -> super::AnalysisSchema {
    let hash = ChunkId::new(hash).unwrap();
    let graph = FederatedTypeGraph::parse(hash, sdl).unwrap();
    super::AnalysisSchema::Supergraph {
        service: ServiceName::new("federation").unwrap(),
        graph: Arc::new(graph),
    }
}

#[tokio::test]
async fn a_federated_document_is_cached_under_the_supergraph_hash_alone() {
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);
    let same = [operation("{ projects { name } }")];

    let first = analyzer
        .analyze_in(&supergraph("a1"), "subject", &same)
        .await;
    let rebuilt = analyzer
        .analyze_in(&supergraph("a1"), "subject", &same)
        .await;
    assert!(matches!(first, Analysis::Analyzed(_)));
    assert_eq!(first, rebuilt);
    assert_eq!(cache.len(), 1);

    analyzer
        .analyze_in(&supergraph("b2"), "subject", &same)
        .await;
    assert_eq!(cache.len(), 2);
}

#[tokio::test]
async fn only_the_analysis_of_a_federated_route_records_what_the_router_validation_leaves() {
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);

    let federated = analyzer
        .analyze_in(
            &supergraph("a1"),
            "subject",
            &[operation("{ projects { name } }")],
        )
        .await;
    let per_service = analyzer
        .analyze(&catalog(), "subject", &[operation("{ orders { id } }")])
        .await;

    let Analysis::Analyzed(federated) = federated else {
        panic!("the federated document is analysed: {federated:?}");
    };
    let Analysis::Analyzed(per_service) = per_service else {
        panic!("the per-service document is analysed: {per_service:?}");
    };
    assert!(federated.pending_validation().is_some());
    assert_eq!(per_service.pending_validation(), None);
}

#[tokio::test]
async fn a_federated_route_refuses_a_subscription_even_when_the_supergraph_defines_it() {
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);
    let schema = supergraph_of("e5", EVERY_KIND);
    let subscription = [operation("subscription { projectChanged { name } }")];
    let batch = [
        operation("{ projects { name } }"),
        operation("subscription { projectChanged { name } }"),
    ];

    let refused = analyzer.analyze_in(&schema, "subject", &subscription).await;
    let again = analyzer.analyze_in(&schema, "subject", &subscription).await;
    let in_a_batch = analyzer.analyze_in(&schema, "subject", &batch).await;
    let query = analyzer
        .analyze_in(&schema, "subject", &[operation("{ projects { name } }")])
        .await;

    let unknown = Analysis::Refused(DecisionReason::UnknownOperation);
    assert_eq!(refused, unknown);
    assert_eq!(again, unknown, "a cached analysis is refused as well");
    assert_eq!(in_a_batch, unknown);
    assert!(matches!(query, Analysis::Analyzed(_)));
}

#[tokio::test]
async fn a_federated_route_refuses_a_subscription_its_supergraph_has_no_root_for() {
    let cache = Arc::new(MapDocumentCache::default());
    let analyzer = analyzer(&cache);
    let schema = supergraph("a1");
    let unknown = Analysis::Refused(DecisionReason::UnknownOperation);
    let malformed = Analysis::Refused(DecisionReason::MalformedOperation);

    for document in [
        "subscription { projects { id } }",
        "subscription { nosuchfield }",
    ] {
        let refused = analyzer
            .analyze_in(&schema, "subject", &[operation(document)])
            .await;
        assert_eq!(refused, unknown, "{document}");
    }
    let unreadable = analyzer
        .analyze_in(&schema, "subject", &[operation("subscription {")])
        .await;
    let unknown_root = analyzer
        .analyze_in(&schema, "subject", &[operation("mutation { nosuchfield }")])
        .await;
    assert_eq!(unreadable, malformed);
    assert_eq!(unknown_root, malformed, "only a subscription is remapped");
    assert_eq!(cache.len(), 0, "a refused analysis is never cached");
}

/// A subscription of `depth` nested selection sets.
fn deep_subscription(depth: usize) -> String {
    format!(
        "subscription {}{}",
        "{ projects ".repeat(depth),
        "}".repeat(depth)
    )
}

/// A subscription of 60 aliased fields, past the alias limit of 50.
fn aliased_subscription() -> String {
    let aliases = (0..60)
        .map(|index| format!("a{index}: projects "))
        .collect::<Vec<_>>()
        .concat();
    format!("subscription {{ {aliases}}}")
}

// QA-5 of issue #27: a well-formed subscription is an unknown operation on a federated route
// before the document limits and the check for something to authorize

#[rstest::rstest]
#[case::typename_only("subscription { __typename }".to_owned())]
#[case::named_typename_only("subscription S { __typename }".to_owned())]
#[case::at_the_depth_limit(deep_subscription(16))]
#[case::far_past_the_depth_limit(deep_subscription(40))]
#[case::past_the_alias_limit(aliased_subscription())]
#[case::past_the_byte_limit(format!(
    "subscription {{ projects {{ id }} }}{}",
    " ".repeat(iam_domain::DocumentLimits::DECISION_API_BYTES)
))]
#[tokio::test]
async fn a_federated_route_refuses_any_well_formed_subscription_as_unknown(
    #[case] document: String,
    #[values(STUB_AND_IAM, EVERY_KIND)] sdl: &str,
) {
    let cache = Arc::new(MapDocumentCache::default());

    let refused = analyzer(&cache)
        .analyze_in(
            &supergraph_of("c3", sdl),
            "subject",
            &[operation(&document)],
        )
        .await;

    assert_eq!(refused, Analysis::Refused(DecisionReason::UnknownOperation));
    assert_eq!(cache.len(), 0, "a refused analysis is never cached");
}

#[rstest::rstest]
#[case::a_query_of_typename_only("{ __typename }", DecisionReason::MalformedOperation)]
#[case::a_subscription_past_the_nesting_bound(
    &deep_subscription(70),
    DecisionReason::LimitsExceeded
)]
#[tokio::test]
async fn a_federated_route_keeps_the_refusal_of_a_document_that_is_no_readable_subscription(
    #[case] document: &str,
    #[case] reason: DecisionReason,
) {
    let cache = Arc::new(MapDocumentCache::default());

    let refused = analyzer(&cache)
        .analyze_in(&supergraph("a1"), "subject", &[operation(document)])
        .await;

    assert_eq!(refused, Analysis::Refused(reason));
}

#[rstest::rstest]
#[case::typename_only("subscription { __typename }".to_owned(), DecisionReason::MalformedOperation)]
#[case::past_the_depth_limit(deep_subscription(16), DecisionReason::LimitsExceeded)]
#[tokio::test]
async fn a_graphql_route_keeps_the_refusal_of_a_subscription(
    #[case] document: String,
    #[case] reason: DecisionReason,
) {
    let cache = Arc::new(MapDocumentCache::default());

    let refused = analyzer(&cache)
        .analyze(&catalog(), "subject", &[operation(&document)])
        .await;

    assert_eq!(refused, Analysis::Refused(reason));
}

#[tokio::test]
async fn a_graphql_route_without_a_subscription_root_keeps_a_subscription_malformed() {
    let cache = Arc::new(MapDocumentCache::default());

    let analysis = analyzer(&cache)
        .analyze(
            &catalog(),
            "subject",
            &[operation("subscription { orders { id } }")],
        )
        .await;

    assert_eq!(
        analysis,
        Analysis::Refused(DecisionReason::MalformedOperation)
    );
}

#[tokio::test]
async fn a_graphql_route_keeps_serving_its_subscriptions() {
    let field = |coordinate: &str, return_type: &str| {
        (
            GraphQlCoordinate::parse(coordinate).unwrap(),
            GraphQlField {
                return_type: GqlName::parse(return_type).unwrap(),
                flags: PermissionFlags::NONE,
            },
        )
    };
    let graph = GraphQlTypeGraph::new(
        [
            field("Subscription.orderChanged", "Order"),
            field("Order.id", "ID"),
        ],
        [],
    )
    .unwrap();
    let catalog = ServiceCatalog::new(service(), seeded_policy_epoch(), Vec::new(), vec![graph]);
    let cache = Arc::new(MapDocumentCache::default());

    let analysis = analyzer(&cache)
        .analyze(
            &catalog,
            "subject",
            &[operation("subscription { orderChanged { id } }")],
        )
        .await;

    assert!(matches!(analysis, Analysis::Analyzed(_)));
}

#[test]
fn the_hit_ratio_of_the_document_cache_is_a_metric() {
    let (log, _guard) = LogRecorder::install();

    super::emit_hit_ratio(1, 2);

    assert_eq!(
        entries(&log),
        ["INFO metrics metric=graphql_document_cache_hit_ratio value=0.5",]
    );
}
