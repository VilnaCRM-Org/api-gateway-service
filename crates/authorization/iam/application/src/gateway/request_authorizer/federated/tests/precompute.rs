//! The precompute of the plans of trusted documents (Story 8.2 of issue #27): a precomputed plan
//! is stored under the key a request for the document produces, charged to no parse budget,
//! never parsed twice, and kept to the security properties of a plan made for a request.

use std::sync::Arc;

use iam_domain::{DecisionReason, PolicySnapshot};
use test_support::log::LogRecorder;

use super::plan_cache::{MapPlanCache, Parses, decide_as, other, two_subjects};
use super::{
    FederatedRequestAuthorizer, SHARED, allowed, bare, bare_authorizer, denied, named, published,
};
use crate::document_cache_fixtures::MapDocumentCache;
use crate::fixtures::principal;
use crate::gateway::graphql_request::{GraphQlRequestAnalyzer, ParseBudgetSettings};
use crate::gateway::request_authorizer::federated::{Precomputed, operation_names};
use crate::gateway::snapshot_reads::FederatedTypeGraphCache;

const BUILDS_METRIC: &str = "iam_gateway_federated_type_graph_builds_total";
const PROJECTS: &str = "{ projects { name ownerRole { id } } }";

/// A budget that refuses every parse a subject would cause.
const NO_BUDGET: ParseBudgetSettings = ParseBudgetSettings {
    misses_per_second: 0,
    bytes_per_second: 0,
};

/// An authorizer over `plans` whose subjects may parse nothing, with the document cache and the
/// parses of its analyzer.
fn without_budget(
    plans: &Arc<MapPlanCache>,
) -> (
    FederatedRequestAuthorizer,
    Arc<MapDocumentCache>,
    Arc<Parses>,
) {
    let documents = Arc::new(MapDocumentCache::default());
    let parses = Arc::new(Parses::default());
    let analyzer =
        GraphQlRequestAnalyzer::new(Arc::<MapDocumentCache>::clone(&documents), NO_BUDGET)
            .with_observer(Arc::<Parses>::clone(&parses));
    let authorizer = FederatedRequestAuthorizer::new(
        Arc::new(bare_authorizer().with_graphql(Arc::new(analyzer))),
        Arc::new(FederatedTypeGraphCache::new()),
    )
    .with_plans(Arc::<MapPlanCache>::clone(plans));
    (authorizer, documents, parses)
}

#[test]
fn a_document_of_one_operation_is_selected_without_a_name_and_by_its_name() {
    assert_eq!(operation_names("{ projects { id } }"), [None]);
    assert_eq!(
        operation_names("query Names { projects { name } }"),
        [None, Some("Names".to_owned())]
    );
}

#[test]
fn a_document_of_several_operations_is_selected_by_each_name_only() {
    assert_eq!(
        operation_names("query B { projects { id } } query A { projects { name } }"),
        [Some("A".to_owned()), Some("B".to_owned())]
    );
}

#[test]
fn a_document_that_does_not_parse_selects_nothing() {
    assert_eq!(
        operation_names("{ projects {"),
        Vec::<Option<String>>::new()
    );
}

#[tokio::test]
async fn a_precomputed_plan_is_charged_to_no_budget_and_answers_the_first_request_without_a_parse()
{
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, documents, parses) = without_budget(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());
    let operations = [named(PROJECTS, None)];

    let precomputed = authorizer.precompute(&snapshot, &operations).await;
    assert_eq!(precomputed, Precomputed::Planned);
    assert_eq!((parses.count(), plans.inserts()), (1, 1));
    assert_eq!(
        documents.len(),
        0,
        "the document cache stays that of requests"
    );

    let holder = decide_as(&authorizer, &snapshot, &principal(), &operations).await;
    let without_name = decide_as(&authorizer, &snapshot, &other(), &operations).await;

    assert_eq!(holder, (allowed(), Vec::new()));
    assert_eq!(
        without_name,
        (
            denied(DecisionReason::PermissionMissing),
            vec!["gql:stub:Project.name".to_owned()]
        )
    );
    assert_eq!((parses.count(), plans.hits()), (1, 2));
}

#[tokio::test]
async fn a_plan_already_cached_is_neither_parsed_nor_inserted_again() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, _documents, parses) = without_budget(&plans);
    let snapshot = two_subjects("a1", |_catalogues| ());
    let operations = [named(PROJECTS, None)];

    let first = authorizer.precompute(&snapshot, &operations).await;
    let again = authorizer.precompute(&snapshot, &operations).await;

    assert_eq!((first, again), (Precomputed::Planned, Precomputed::Cached));
    assert_eq!((parses.count(), plans.inserts(), plans.hits()), (1, 1, 0));
}

#[tokio::test]
async fn a_refused_plan_is_cached_as_refused_and_a_refused_analysis_caches_nothing() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, _documents, _parses) = without_budget(&plans);
    let shared: Arc<dyn PolicySnapshot> =
        Arc::new(published(bare(&["gql:stub:*"]), "b2", SHARED, |_stub| ()));
    let orphan = [named("{ orphan { name } }", None)];
    let unknown = [named("{ projects { nope } }", None)];

    let refused_plan = authorizer.precompute(&shared, &orphan).await;
    let refused_analysis = authorizer.precompute(&shared, &unknown).await;

    assert_eq!(
        (refused_plan, refused_analysis),
        (Precomputed::Planned, Precomputed::Refused)
    );
    assert_eq!(plans.inserts(), 1);
    assert!(plans.plan(&orphan, "b2").is_refused());
    let decided = decide_as(&authorizer, &shared, &principal(), &orphan).await;
    assert_eq!(
        decided,
        (denied(DecisionReason::UnknownOperation), Vec::new())
    );
}

#[tokio::test]
async fn nothing_is_precomputed_without_a_plan_cache_an_analyzer_or_a_supergraph() {
    let plans = Arc::new(MapPlanCache::default());
    let (authorizer, _documents, parses) = without_budget(&plans);
    let operations = [named(PROJECTS, None)];
    let with_supergraph = two_subjects("a1", |_catalogues| ());
    let without_supergraph: Arc<dyn PolicySnapshot> = Arc::new(bare(&["gql:stub:*"]));
    let uncached = FederatedRequestAuthorizer::new(
        Arc::new(
            bare_authorizer().with_graphql(Arc::new(GraphQlRequestAnalyzer::new(
                Arc::new(MapDocumentCache::default()),
                NO_BUDGET,
            ))),
        ),
        Arc::new(FederatedTypeGraphCache::new()),
    );
    let unanalysed = FederatedRequestAuthorizer::new(
        Arc::new(bare_authorizer()),
        Arc::new(FederatedTypeGraphCache::new()),
    )
    .with_plans(Arc::<MapPlanCache>::clone(&plans));

    let outcomes = [
        authorizer
            .precompute(&without_supergraph, &operations)
            .await,
        uncached.precompute(&with_supergraph, &operations).await,
        unanalysed.precompute(&with_supergraph, &operations).await,
    ];

    assert_eq!(outcomes, [Precomputed::Skipped; 3]);
    assert_eq!((parses.count(), plans.inserts()), (0, 0));
}

#[tokio::test]
async fn preparing_a_snapshot_builds_its_type_graph_once_so_that_its_requests_only_read_it() {
    let (recorder, _guard) = LogRecorder::install();
    let graphs = Arc::new(FederatedTypeGraphCache::new());
    let authorizer = FederatedRequestAuthorizer::new(
        Arc::new(bare_authorizer()),
        Arc::<FederatedTypeGraphCache>::clone(&graphs),
    );
    let with_supergraph = two_subjects("a1", |_catalogues| ());
    let without_supergraph: Arc<dyn PolicySnapshot> = Arc::new(bare(&["gql:stub:*"]));

    let prepared = authorizer.prepare(with_supergraph.as_ref()).await;
    let none = authorizer.prepare(without_supergraph.as_ref()).await;
    let read = graphs.read(with_supergraph.as_ref()).await;

    assert!(prepared && read.is_some());
    assert!(!none);
    let builds: Vec<_> = recorder
        .lines()
        .into_iter()
        .filter(|line| line.field("metric") == Some(BUILDS_METRIC))
        .collect();
    assert_eq!(builds.len(), 1, "{builds:?}");
}
