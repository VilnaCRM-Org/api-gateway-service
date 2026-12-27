use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use iam_application::{
    FederatedPlanCache as _, FederatedRequestAuthorizer, FederatedTypeGraphCache, GraphQlOperation,
    GraphQlRequestAnalyzer, ParseBudgetSettings, ParseObserver, ParseSite, PolicyVersionBoard,
    RequestAuthorizer,
};
use iam_domain::{
    ChunkId, DocumentCache, DocumentHash, PolicySnapshot, PolicyVersion, PolicyView,
    PublishedSupergraph,
};
use iam_infrastructure::{DocumentCacheSettings, MokaDocumentCache};
use sha2::{Digest as _, Sha256};
use test_support::bus::FakeCommandBus;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::id::SequenceUuidGenerator;
use test_support::token::FakeTokenRepository;
use tokio::sync::watch;

use super::{PRECOMPUTE_TASK, PlanPrecompute, Refresh, Summary, spawn_precompute};
use crate::bootstrap::gateway::federated_plan_cache::MokaFederatedPlanCache;
use crate::bootstrap::{TaskMode, TaskSupervisor};

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../../../../../authorization/iam/domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

const PROJECTS: &str = "{ projects { id } }";
const NAMES: &str = "query Names { projects { name } }";
const BOTH: &str = "query Ids { projects { id } } query Owners { projects { ownerRole { id } } }";
const UNKNOWN: &str = "{ projects { nope } }";

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

/// The snapshot of `at` with the golden supergraph under `hash` and the trusted `documents`.
fn snapshot(at: i64, hash: &str, documents: &[&str]) -> Arc<dyn PolicySnapshot> {
    let mut snapshot = GatewaySnapshot::at(version(at)).with_supergraph(PublishedSupergraph {
        hash: ChunkId::new(hash).unwrap(),
        text: Arc::from(STUB_AND_IAM),
    });
    for document in documents {
        snapshot =
            snapshot.with_trusted_document(DocumentHash::new(&sha256(document)).unwrap(), document);
    }
    Arc::new(snapshot)
}

fn operation(document: &str, name: Option<&str>) -> [GraphQlOperation; 1] {
    [GraphQlOperation {
        document: document.to_owned(),
        operation_name: name.map(str::to_owned),
    }]
}

/// Counts the parses.
#[derive(Debug, Default)]
struct Parses(AtomicUsize);

impl Parses {
    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl ParseObserver for Parses {
    fn parsed(&self, _site: ParseSite, _bytes: usize) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// The authorizer of the pipeline over a plan cache of `capacity`, with that cache and the parses
/// of its analyzer.
fn authorizer(
    capacity: u64,
) -> (
    Arc<FederatedRequestAuthorizer>,
    Arc<MokaFederatedPlanCache>,
    Arc<Parses>,
) {
    let documents: Arc<dyn DocumentCache> =
        Arc::new(MokaDocumentCache::new(DocumentCacheSettings {
            capacity_bytes: 1 << 20,
            time_to_idle: Duration::from_mins(1),
        }));
    let parses = Arc::new(Parses::default());
    let analyzer = GraphQlRequestAnalyzer::new(documents, ParseBudgetSettings::default())
        .with_observer(Arc::<Parses>::clone(&parses));
    let authorizer = RequestAuthorizer::new(
        Arc::new(FakeTokenRepository::new()),
        Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        Arc::new(FakeCommandBus::unregistered()),
    )
    .with_graphql(Arc::new(analyzer));
    let plans = Arc::new(MokaFederatedPlanCache::new(capacity));
    let federated = FederatedRequestAuthorizer::new(
        Arc::new(authorizer),
        Arc::new(FederatedTypeGraphCache::new()),
    )
    .with_plans(Arc::<MokaFederatedPlanCache>::clone(&plans));
    (Arc::new(federated), plans, parses)
}

/// A view whose published snapshot the test replaces.
#[derive(Debug, Default)]
struct SwappedView {
    snapshot: Mutex<Option<Arc<dyn PolicySnapshot>>>,
}

impl SwappedView {
    fn publish(&self, snapshot: Arc<dyn PolicySnapshot>) {
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    }
}

impl PolicyView for SwappedView {
    fn current(&self) -> Option<Arc<dyn PolicySnapshot>> {
        self.snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A view that publishes `before` for its first `calls` reads and `after` from then on.
#[derive(Debug)]
struct ShiftingView {
    reads: AtomicUsize,
    calls: usize,
    before: Arc<dyn PolicySnapshot>,
    after: Option<Arc<dyn PolicySnapshot>>,
}

impl PolicyView for ShiftingView {
    fn current(&self) -> Option<Arc<dyn PolicySnapshot>> {
        if self.reads.fetch_add(1, Ordering::SeqCst) < self.calls {
            Some(Arc::clone(&self.before))
        } else {
            self.after.clone()
        }
    }
}

fn running() -> (watch::Sender<bool>, watch::Receiver<bool>) {
    watch::channel(false)
}

fn planned(planned: usize, cached: usize, unplanned: usize, skipped: usize) -> Refresh {
    Refresh::Precomputed(Summary {
        planned,
        cached,
        unplanned,
        skipped,
    })
}

#[tokio::test]
async fn nothing_is_planned_before_a_snapshot_or_without_a_supergraph() {
    let (federated, plans, parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let view = SwappedView::default();
    let (_stop, stopping) = running();

    let before = precompute.refresh(&view, &stopping).await;
    view.publish(Arc::new(
        GatewaySnapshot::at(version(7))
            .with_trusted_document(DocumentHash::new(&sha256(PROJECTS)).unwrap(), PROJECTS),
    ));
    let without_supergraph = precompute.refresh(&view, &stopping).await;

    assert_eq!(
        (before, without_supergraph),
        (Refresh::Nothing, Refresh::Nothing)
    );
    assert_eq!((parses.count(), plans.entry_count()), (0, 0));
}

#[tokio::test]
async fn a_new_supergraph_plans_every_operation_under_the_key_of_its_hash_requests() {
    let (federated, plans, parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let view = SwappedView::default();
    let (_stop, stopping) = running();
    view.publish(snapshot(7, "a1", &[PROJECTS, NAMES, BOTH, UNKNOWN]));

    let refreshed = precompute.refresh(&view, &stopping).await;

    assert_eq!(refreshed, planned(5, 0, 1, 0));
    assert_eq!(parses.count(), 6);
    assert_eq!(plans.entry_count(), 5);
    let supergraph = ChunkId::new("a1").unwrap();
    for (document, name) in [
        (PROJECTS, None),
        (NAMES, None),
        (NAMES, Some("Names")),
        (BOTH, Some("Ids")),
        (BOTH, Some("Owners")),
    ] {
        assert!(
            plans.contains(&operation(document, name), &supergraph),
            "{document} {name:?}"
        );
    }
    assert!(!plans.contains(&operation(BOTH, None), &supergraph));
    assert!(!plans.contains(&operation(UNKNOWN, None), &supergraph));
}

#[tokio::test]
async fn a_snapshot_that_changes_neither_the_supergraph_nor_the_documents_plans_nothing() {
    let (federated, _plans, parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let view = SwappedView::default();
    let (_stop, stopping) = running();
    view.publish(snapshot(7, "a1", &[PROJECTS, NAMES]));
    let first = precompute.refresh(&view, &stopping).await;

    let same = precompute.refresh(&view, &stopping).await;
    view.publish(snapshot(8, "a1", &[NAMES, PROJECTS]));
    let newer = precompute.refresh(&view, &stopping).await;

    assert_eq!(first, planned(3, 0, 0, 0));
    assert_eq!((same, newer), (Refresh::Unchanged, Refresh::Unchanged));
    assert_eq!(parses.count(), 3);
}

#[tokio::test]
async fn a_new_supergraph_or_a_new_document_plans_again_and_keeps_the_plans_it_has() {
    let (federated, plans, parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let view = SwappedView::default();
    let (_stop, stopping) = running();
    view.publish(snapshot(7, "a1", &[PROJECTS]));
    precompute.refresh(&view, &stopping).await;

    view.publish(snapshot(8, "a2", &[PROJECTS]));
    let new_supergraph = precompute.refresh(&view, &stopping).await;
    view.publish(snapshot(9, "a2", &[PROJECTS, NAMES]));
    let new_document = precompute.refresh(&view, &stopping).await;

    assert_eq!(new_supergraph, planned(1, 0, 0, 0));
    assert_eq!(new_document, planned(2, 1, 0, 0));
    assert_eq!((parses.count(), plans.entry_count()), (4, 4));
}

/// What `work` returns, run on a runtime of its own, with the text of the log entries it writes.
fn logged(work: impl Future<Output = Refresh>) -> (Refresh, String) {
    let written = Written::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(written.clone())
        .finish();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let refreshed = tracing::subscriber::with_default(subscriber, || runtime.block_on(work));
    (refreshed, written.text())
}

#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl Written {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl std::io::Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for Written {
    type Writer = Self;

    fn make_writer(&'writer self) -> Self {
        self.clone()
    }
}

#[test]
fn a_new_supergraph_without_trusted_documents_has_its_type_graph_built_off_the_request_path() {
    let (federated, _plans, _parses) = authorizer(100);
    let view = Arc::new(SwappedView::default());
    view.publish(snapshot(7, "a1", &[]));
    let (_stop, stopping) = running();
    let run_view = Arc::clone(&view);

    let (refreshed, log) = logged(async move {
        let mut precompute = PlanPrecompute::new(federated, 100);
        let first = precompute.refresh(run_view.as_ref(), &stopping).await;
        let again = precompute.refresh(run_view.as_ref(), &stopping).await;
        assert_eq!(again, Refresh::Unchanged);
        first
    });

    assert_eq!(refreshed, planned(0, 0, 0, 0));
    assert_eq!(
        log.matches("iam_gateway_federated_type_graph_builds_total")
            .count(),
        1,
        "{log}"
    );
    assert!(log.contains("built"), "{log}");
}

#[test]
fn more_documents_than_the_capacity_insert_at_most_the_capacity_and_one_entry_names_the_skipped() {
    let (federated, plans, _parses) = authorizer(2);
    let mut precompute = PlanPrecompute::new(federated, 2);
    let view = SwappedView::default();
    let (_stop, stopping) = running();
    view.publish(snapshot(
        7,
        "a1",
        &[
            PROJECTS,
            "{ projects { name } }",
            "{ projects { ownerRole { id } } }",
        ],
    ));

    let (refreshed, text) = logged(precompute.refresh(&view, &stopping));

    assert_eq!(refreshed, planned(2, 0, 0, 1));
    assert_eq!(plans.entry_count(), 2);
    let entries: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("skipped="))
        .collect();
    assert_eq!(entries.len(), 1, "{text}");
    for expected in ["WARN", "skipped=1", "planned=2", "hash=\"a1\""] {
        assert!(
            entries.iter().all(|entry| entry.contains(expected)),
            "{text}"
        );
    }
}

#[test]
fn a_run_within_the_capacity_logs_one_info_entry() {
    let (federated, _plans, _parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let view = SwappedView::default();
    let (_stop, stopping) = running();
    view.publish(snapshot(7, "a1", &[PROJECTS]));

    let (refreshed, text) = logged(precompute.refresh(&view, &stopping));

    assert_eq!(refreshed, planned(1, 0, 0, 0));
    let entries: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("skipped="))
        .collect();
    assert_eq!(entries.len(), 1, "{text}");
    assert!(
        entries
            .iter()
            .all(|entry| entry.contains("INFO") && entry.contains("skipped=0"))
    );
}

#[tokio::test]
async fn a_stopping_task_ends_the_run_and_the_next_look_plans_it() {
    let (federated, plans, _parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let view = SwappedView::default();
    view.publish(snapshot(7, "a1", &[PROJECTS]));
    let (stop, stopping) = running();
    stop.send_replace(true);

    let stopped = precompute.refresh(&view, &stopping).await;
    stop.send_replace(false);
    let resumed = precompute.refresh(&view, &stopping).await;

    assert_eq!(stopped, Refresh::Superseded);
    assert_eq!(resumed, planned(1, 0, 0, 0));
    assert_eq!(plans.entry_count(), 1);
}

#[tokio::test]
async fn a_newer_snapshot_with_other_documents_or_none_supersedes_the_run() {
    for after in [Some(snapshot(8, "a2", &[PROJECTS, NAMES])), None] {
        let (federated, plans, _parses) = authorizer(100);
        let mut precompute = PlanPrecompute::new(federated, 100);
        let (_stop, stopping) = running();
        let view = ShiftingView {
            reads: AtomicUsize::new(0),
            calls: 2,
            before: snapshot(7, "a1", &[PROJECTS, NAMES]),
            after,
        };

        let superseded = precompute.refresh(&view, &stopping).await;

        assert_eq!(superseded, Refresh::Superseded);
        assert_eq!(plans.entry_count(), 1, "one operation was planned before");
    }
}

#[tokio::test]
async fn a_newer_snapshot_with_the_same_supergraph_and_documents_lets_the_run_finish() {
    let (federated, plans, _parses) = authorizer(100);
    let mut precompute = PlanPrecompute::new(federated, 100);
    let (_stop, stopping) = running();
    let view = ShiftingView {
        reads: AtomicUsize::new(0),
        calls: 2,
        before: snapshot(7, "a1", &[PROJECTS, NAMES]),
        after: Some(snapshot(8, "a1", &[PROJECTS, NAMES])),
    };

    let finished = precompute.refresh(&view, &stopping).await;

    assert_eq!(finished, planned(3, 0, 0, 0));
    assert_eq!(plans.entry_count(), 3);
}

#[tokio::test]
async fn the_task_plans_after_every_announced_version_until_stopped() {
    let (federated, plans, _parses) = authorizer(100);
    let view = Arc::new(SwappedView::default());
    let versions = Arc::new(PolicyVersionBoard::new());
    let (stop, stopping) = running();
    let published: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&view);
    let task = tokio::spawn(super::precompute_published(
        PlanPrecompute::new(federated, 100),
        published,
        Arc::clone(&versions),
        stopping,
    ));

    view.publish(snapshot(7, "a1", &[PROJECTS]));
    versions.note_published(Some(version(7)));
    let supergraph = ChunkId::new("a1").unwrap();
    for _ in 0..500 {
        if plans.contains(&operation(PROJECTS, None), &supergraph) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(plans.contains(&operation(PROJECTS, None), &supergraph));

    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_composition_root_starts_one_supervised_task() {
    let (federated, _plans, _parses) = authorizer(100);
    let (_stop, stopping) = running();
    let mut tasks = TaskSupervisor::new(TaskMode::Test, stopping);
    let view: Arc<dyn PolicyView> = Arc::new(SwappedView::default());

    spawn_precompute(
        &mut tasks,
        PlanPrecompute::new(federated, 100),
        view,
        Arc::new(PolicyVersionBoard::new()),
    );

    assert_eq!(tasks.len(), 1);
    assert_eq!(PRECOMPUTE_TASK, "gateway-federated-plan-precompute");
}

#[test]
fn the_outcome_of_a_precompute_is_logged_with_its_counts() {
    let (recorder, _guard) = test_support::log::LogRecorder::install();

    let summary = Summary {
        planned: 1,
        cached: 2,
        unplanned: 3,
        skipped: 4,
    };
    super::log_complete("h", summary);
    super::log_partial("h", summary);

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.message, line.fields))
        .collect();
    let expected = [
        (
            tracing::Level::INFO,
            "the plans of the trusted documents were precomputed".to_owned(),
            vec![
                ("hash".to_owned(), "h".to_owned()),
                ("planned".to_owned(), "1".to_owned()),
                ("cached".to_owned(), "2".to_owned()),
                ("unplanned".to_owned(), "3".to_owned()),
                ("skipped".to_owned(), "4".to_owned()),
            ],
        ),
        (
            tracing::Level::WARN,
            "the plans of the trusted documents were precomputed up to the capacity of the plan cache; the skipped documents are planned on their first request".to_owned(),
            vec![
                ("hash".to_owned(), "h".to_owned()),
                ("planned".to_owned(), "1".to_owned()),
                ("cached".to_owned(), "2".to_owned()),
                ("unplanned".to_owned(), "3".to_owned()),
                ("skipped".to_owned(), "4".to_owned()),
            ],
        ),
    ];
    assert_eq!(lines, expected);
}
