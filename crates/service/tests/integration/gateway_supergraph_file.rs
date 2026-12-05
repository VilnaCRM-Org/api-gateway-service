//! The supergraph file of the router sidecar (Story 3.9 of issue #27, ADR 0034) in process: the
//! writer of production over a snapshot double that the tests replace, a directory of its own per
//! test, the metrics registry and the readiness probe of the pod.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iam_application::{FreshnessState, NotReady, PodProbes, PodStatus, PolicyVersionBoard};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    BootClock as _, BootInstant, ChunkId, FreshnessRule, PolicySnapshot, PolicyVersion, PolicyView,
    PublishedSupergraph,
};
use service::bootstrap::gateway::metrics::{Metrics, Plane};
use service::bootstrap::gateway::supergraph_file::{
    INFO_METRIC, Refresh, SupergraphFile, WRITES_METRIC, write_published,
};
use sha2::{Digest as _, Sha256};
use test_support::boot_clock::FakeBootClock;
use test_support::gateway_snapshot::GatewaySnapshot;
use tokio::sync::watch;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

static DIRECTORIES: AtomicUsize = AtomicUsize::new(0);

/// A directory of its own under the temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let number = DIRECTORIES.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "integration-supergraph-file-{}-{number}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("supergraph.graphql")
    }

    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

/// A supergraph SDL whose one root field is named after `field`, padded with a description of
/// `padding` bytes.
fn sdl(field: &str, padding: usize) -> String {
    format!(
        "schema @link(url: \"https://specs.apollo.dev/link/v1.0\") @link(url: \"https://specs.apollo.dev/join/v0.3\", for: EXECUTION) {{ query: Query }}\n\"\"\"{}\"\"\"\ntype Query {{ {field}: Int }}\n",
        "x".repeat(padding)
    )
}

fn snapshot(at: i64, text: &str) -> GatewaySnapshot {
    GatewaySnapshot::at(PolicyVersion::new(at).unwrap()).with_supergraph(PublishedSupergraph {
        hash: ChunkId::new(&sha256(text.as_bytes())).unwrap(),
        text: Arc::from(text),
    })
}

/// A view whose published snapshot the test replaces.
#[derive(Debug, Default)]
struct SwappedView {
    snapshot: Mutex<Option<Arc<dyn PolicySnapshot>>>,
}

impl SwappedView {
    fn publish(&self, snapshot: GatewaySnapshot) {
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(snapshot));
    }

    fn withdraw(&self) {
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = None;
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

/// A started pod with a fresh proof over `view`, and its status.
fn ready_pod(view: Arc<SwappedView>) -> (PodProbes, Arc<PodStatus>) {
    let clock = Arc::new(FakeBootClock::starting_at(BootInstant::from_elapsed(
        Duration::from_secs(100),
    )));
    let state = Arc::new(FreshnessState::new(
        FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&clock),
    ));
    let status = Arc::new(PodStatus::new());
    status.mark_keys_parsed();
    status.mark_config_gates_passed();
    status.mark_bootstrapped();
    let probes = PodProbes::new(Arc::clone(&status), Arc::clone(&state), view);
    state.attach(
        FreshnessProof {
            taken_at: clock.now(),
            watermark: 1,
        },
        PolicyVersion::new(3).unwrap(),
    );
    (probes, status)
}

fn line_of(metrics: &Metrics, line: &str) -> bool {
    metrics
        .render(Plane::Gateway)
        .lines()
        .any(|rendered| rendered == line)
}

#[tokio::test]
async fn the_applied_supergraph_is_written_byte_for_byte_and_reported_by_hash() {
    let metrics = Arc::new(Metrics::new());
    let _subscriber = tracing::subscriber::set_default(Registry::default().with(metrics.layer()));
    let scratch = Scratch::new();
    let view = Arc::new(SwappedView::default());
    let (probes, status) = ready_pod(Arc::clone(&view));
    let text = sdl("projects", 64);
    view.publish(snapshot(3, &text));
    let mut file = SupergraphFile::new(scratch.file(), status);

    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Written);

    let written = std::fs::read(scratch.file()).unwrap();
    assert_eq!(written, text.as_bytes());
    let hash = sha256(&written);
    assert_eq!(hash, sha256(text.as_bytes()));
    assert!(
        line_of(&metrics, &format!("{INFO_METRIC}{{hash=\"{hash}\"}} 1")),
        "{}",
        metrics.render(Plane::Gateway)
    );
    assert!(line_of(
        &metrics,
        &format!("{WRITES_METRIC}{{outcome=\"written\"}} 1")
    ));
    assert_eq!(
        scratch.entries(),
        ["supergraph.graphql"],
        "no temporary file remains"
    );
    assert_eq!(probes.ready(), Ok(()));
}

#[tokio::test]
async fn an_unchanged_hash_keeps_the_file_and_a_new_one_replaces_it_by_a_rename() {
    let scratch = Scratch::new();
    let view = Arc::new(SwappedView::default());
    let (_probes, status) = ready_pod(Arc::clone(&view));
    let mut file = SupergraphFile::new(scratch.file(), status);
    let first = sdl("projects", 64);
    view.publish(snapshot(3, &first));
    file.refresh(view.as_ref()).await;
    let before = std::fs::metadata(scratch.file()).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    view.publish(snapshot(4, &first));
    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Unchanged);
    assert_eq!(
        std::fs::metadata(scratch.file())
            .unwrap()
            .modified()
            .unwrap(),
        before.modified().unwrap(),
        "the modification time is unchanged"
    );

    let second = sdl("roles", 64);
    view.publish(snapshot(5, &second));
    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Written);
    assert_eq!(std::fs::read_to_string(scratch.file()).unwrap(), second);
    assert_eq!(scratch.entries(), ["supergraph.graphql"]);
}

#[tokio::test]
async fn a_reader_never_observes_a_partial_file() {
    let scratch = Scratch::new();
    let view = Arc::new(SwappedView::default());
    let versions = Arc::new(PolicyVersionBoard::new());
    let (_probes, status) = ready_pod(Arc::clone(&view));
    let large: Vec<String> = ["alpha", "beta", "gamma", "delta"]
        .iter()
        .map(|field| sdl(field, 2 * 1024 * 1024))
        .collect();
    view.publish(snapshot(1, &large[0]));
    let (stop, stopping) = watch::channel(false);
    let published: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&view);
    let writer = tokio::spawn(write_published(
        SupergraphFile::new(scratch.file(), status),
        published,
        Arc::clone(&versions),
        stopping,
    ));
    while std::fs::read(scratch.file()).is_err() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let (path, done, large) = (scratch.file(), Arc::clone(&done), large.clone());
        std::thread::spawn(move || {
            let mut reads = 0_usize;
            while !done.load(Ordering::SeqCst) {
                let read = std::fs::read_to_string(&path).unwrap();
                assert!(
                    large.contains(&read),
                    "a partial file of {} bytes",
                    read.len()
                );
                reads += 1;
            }
            reads
        })
    };

    for (at, text) in (2_i64..).zip(large.iter().cycle().skip(1).take(12)) {
        view.publish(snapshot(at, text));
        versions.note_published(Some(PolicyVersion::new(at).unwrap()));
        for _ in 0..500 {
            if std::fs::read_to_string(scratch.file()).is_ok_and(|read| &read == text) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    done.store(true, Ordering::SeqCst);

    assert!(reader.join().unwrap() > 0);
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), writer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scratch.entries(), ["supergraph.graphql"]);
}

#[tokio::test]
async fn no_supergraph_creates_no_file_and_a_stale_snapshot_keeps_the_last_one() {
    let scratch = Scratch::new();
    let view = Arc::new(SwappedView::default());
    let (_probes, status) = ready_pod(Arc::clone(&view));
    let mut file = SupergraphFile::new(scratch.file(), status);

    view.publish(GatewaySnapshot::at(PolicyVersion::new(2).unwrap()));
    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Nothing);
    assert_eq!(scratch.entries(), Vec::<String>::new());

    let text = sdl("projects", 16);
    view.publish(snapshot(3, &text));
    file.refresh(view.as_ref()).await;
    view.withdraw();
    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Nothing);
    assert_eq!(std::fs::read_to_string(scratch.file()).unwrap(), text);
}

#[tokio::test]
async fn a_failed_write_is_logged_counted_and_keeps_the_pod_unready_until_a_retry_succeeds() {
    let metrics = Arc::new(Metrics::new());
    let _subscriber = tracing::subscriber::set_default(Registry::default().with(metrics.layer()));
    let scratch = Scratch::new();
    let directory = scratch.0.join("shared");
    std::fs::write(&directory, b"not a directory").unwrap();
    let view = Arc::new(SwappedView::default());
    let (probes, status) = ready_pod(Arc::clone(&view));
    let mut file = SupergraphFile::new(directory.join("supergraph.graphql"), status);
    view.publish(snapshot(3, &sdl("projects", 16)));

    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Failed);
    assert!(line_of(
        &metrics,
        &format!("{WRITES_METRIC}{{outcome=\"failed\"}} 1")
    ));
    assert_eq!(probes.ready(), Err(NotReady::SupergraphFileNotWritten));

    std::fs::remove_file(&directory).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let text = sdl("roles", 16);
    view.publish(snapshot(4, &text));
    assert_eq!(file.refresh(view.as_ref()).await, Refresh::Written);

    assert_eq!(probes.ready(), Ok(()));
    assert!(line_of(
        &metrics,
        &format!("{WRITES_METRIC}{{outcome=\"written\"}} 1")
    ));
    assert_eq!(
        std::fs::read_to_string(directory.join("supergraph.graphql")).unwrap(),
        text
    );
    assert_eq!(scratch.entries(), ["shared"]);
}
