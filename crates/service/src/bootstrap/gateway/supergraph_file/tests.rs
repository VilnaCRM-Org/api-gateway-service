use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use iam_application::{PodStatus, PolicyVersionBoard};
use iam_domain::{ChunkId, PolicySnapshot, PolicyVersion, PolicyView, PublishedSupergraph};
use sha2::{Digest as _, Sha256};
use test_support::boot_clock::FakeBootClock;
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::policy_bootstrap_log::FakePolicyBootstrapLog;
use tokio::sync::watch;

use super::{Refresh, SupergraphFile, WRITER_TASK, spawn_for, spawn_writer, write_atomically};
use crate::bootstrap::gateway::policy::PolicyAdapters;
use crate::bootstrap::{TaskMode, TaskSupervisor};

const FIRST: &str = "schema @link(url: \"https://specs.apollo.dev/link/v1.0\") { query: Query }\ntype Query { a: Int }\n";
const SECOND: &str = "schema @link(url: \"https://specs.apollo.dev/link/v1.0\") { query: Query }\ntype Query { a: Int b: Int }\n";

static DIRECTORIES: AtomicUsize = AtomicUsize::new(0);

/// A directory of its own under the temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let number = DIRECTORIES.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "gateway-supergraph-file-{}-{number}",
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

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

fn supergraph(text: &str) -> PublishedSupergraph {
    PublishedSupergraph {
        hash: ChunkId::new(&sha256(text)).unwrap(),
        text: Arc::from(text),
    }
}

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

fn with_supergraph(at: i64, text: &str) -> GatewaySnapshot {
    GatewaySnapshot::at(version(at)).with_supergraph(supergraph(text))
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

fn writer(path: &Path) -> (SupergraphFile, Arc<PodStatus>) {
    let status = Arc::new(PodStatus::new());
    (
        SupergraphFile::new(path.to_path_buf(), Arc::clone(&status)),
        status,
    )
}

#[tokio::test]
async fn the_file_holds_the_sdl_of_the_snapshot_and_no_temporary_file_remains() {
    let scratch = Scratch::new();
    let (mut file, status) = writer(&scratch.file());
    let view = SwappedView::default();
    view.publish(with_supergraph(3, FIRST));

    assert_eq!(file.refresh(&view).await, Refresh::Written);

    let written = std::fs::read(scratch.file()).unwrap();
    assert_eq!(written, FIRST.as_bytes());
    assert_eq!(
        sha256(std::str::from_utf8(&written).unwrap()),
        sha256(FIRST)
    );
    assert_eq!(scratch.entries(), ["supergraph.graphql"]);
    assert!(!status.is_supergraph_file_failed());
}

#[tokio::test]
async fn the_same_hash_is_not_written_again_and_a_new_one_is_renamed_over_the_file() {
    let scratch = Scratch::new();
    let (mut file, _status) = writer(&scratch.file());
    let view = SwappedView::default();
    view.publish(with_supergraph(3, FIRST));
    file.refresh(&view).await;
    let before = std::fs::metadata(scratch.file()).unwrap();

    view.publish(with_supergraph(4, FIRST));
    assert_eq!(file.refresh(&view).await, Refresh::Unchanged);
    let same = std::fs::metadata(scratch.file()).unwrap();
    assert_eq!(same.modified().unwrap(), before.modified().unwrap());
    assert_eq!(same.ino(), before.ino());

    view.publish(with_supergraph(5, SECOND));
    assert_eq!(file.refresh(&view).await, Refresh::Written);
    let replaced = std::fs::metadata(scratch.file()).unwrap();
    assert_ne!(
        replaced.ino(),
        before.ino(),
        "a new file was renamed over it"
    );
    assert_eq!(std::fs::read_to_string(scratch.file()).unwrap(), SECOND);
    assert_eq!(scratch.entries(), ["supergraph.graphql"]);
}

#[tokio::test]
async fn a_snapshot_without_a_supergraph_creates_no_file() {
    let scratch = Scratch::new();
    let (mut file, _status) = writer(&scratch.file());
    let view = SwappedView::default();

    assert_eq!(file.refresh(&view).await, Refresh::Nothing);
    view.publish(GatewaySnapshot::at(version(3)));
    assert_eq!(file.refresh(&view).await, Refresh::Nothing);

    assert_eq!(scratch.entries(), Vec::<String>::new());
}

#[tokio::test]
async fn a_withdrawn_snapshot_or_one_without_a_supergraph_keeps_the_last_file() {
    let scratch = Scratch::new();
    let (mut file, _status) = writer(&scratch.file());
    let view = SwappedView::default();
    view.publish(with_supergraph(3, FIRST));
    file.refresh(&view).await;

    view.withdraw();
    assert_eq!(file.refresh(&view).await, Refresh::Nothing);
    view.publish(GatewaySnapshot::at(version(4)));
    assert_eq!(file.refresh(&view).await, Refresh::Nothing);

    assert_eq!(std::fs::read_to_string(scratch.file()).unwrap(), FIRST);
}

#[tokio::test]
async fn a_failed_write_is_counted_against_readiness_and_retried_until_it_succeeds() {
    let scratch = Scratch::new();
    let blocked = scratch.0.join("blocked");
    std::fs::write(&blocked, b"a file, not a directory").unwrap();
    let target = blocked.join("supergraph.graphql");
    let (mut file, status) = writer(&target);
    let view = SwappedView::default();
    view.publish(with_supergraph(3, FIRST));

    assert_eq!(file.refresh(&view).await, Refresh::Failed);
    assert!(status.is_supergraph_file_failed());
    assert_eq!(file.refresh(&view).await, Refresh::Failed, "retried");

    std::fs::remove_file(&blocked).unwrap();
    std::fs::create_dir_all(&blocked).unwrap();
    view.publish(with_supergraph(4, FIRST));
    assert_eq!(file.refresh(&view).await, Refresh::Written);
    assert!(!status.is_supergraph_file_failed());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), FIRST);
}

#[tokio::test]
async fn a_supergraph_already_in_the_file_clears_a_failure_of_a_newer_one() {
    let scratch = Scratch::new();
    let (mut file, status) = writer(&scratch.file());
    let view = SwappedView::default();
    view.publish(with_supergraph(3, FIRST));
    file.refresh(&view).await;
    status.mark_supergraph_file_failed();

    assert_eq!(file.refresh(&view).await, Refresh::Unchanged);
    assert!(!status.is_supergraph_file_failed());
}

#[tokio::test]
async fn a_path_that_names_no_file_fails_and_creates_nothing() {
    let scratch = Scratch::new();
    let (mut file, status) = writer(&scratch.0.join(".."));
    let view = SwappedView::default();
    view.publish(with_supergraph(3, FIRST));

    assert_eq!(file.refresh(&view).await, Refresh::Failed);
    assert!(status.is_supergraph_file_failed());
    assert_eq!(scratch.entries(), Vec::<String>::new());
}

#[test]
fn a_failed_rename_removes_the_temporary_file() {
    let scratch = Scratch::new();
    let target = scratch.file();
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("occupied"), b"x").unwrap();

    let error = write_atomically(&target, FIRST.as_bytes()).unwrap_err();

    assert_ne!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(scratch.entries(), ["supergraph.graphql"]);
}

async fn eventually(path: &Path, expected: &str) {
    for _ in 0..500 {
        if std::fs::read_to_string(path).is_ok_and(|text| text == expected) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} never held the expected supergraph", path.display());
}

#[tokio::test]
async fn the_task_writes_after_every_announced_version_and_on_the_recheck_until_stopped() {
    let scratch = Scratch::new();
    let view = Arc::new(SwappedView::default());
    let versions = Arc::new(PolicyVersionBoard::new());
    let (file, _status) = writer(&scratch.file());
    let (stop, stopping) = watch::channel(false);
    let published: Arc<dyn PolicyView> = Arc::<SwappedView>::clone(&view);
    let task = tokio::spawn(super::write_published(
        file,
        published,
        Arc::clone(&versions),
        stopping,
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        scratch.entries(),
        Vec::<String>::new(),
        "nothing is published yet"
    );

    view.publish(with_supergraph(7, FIRST));
    versions.note_published(Some(version(7)));
    eventually(&scratch.file(), FIRST).await;

    view.publish(with_supergraph(7, SECOND));
    eventually(&scratch.file(), SECOND).await;

    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_task_is_started_only_for_a_configured_file() {
    let scratch = Scratch::new();
    let (_stop, stopping) = watch::channel(false);
    let mut tasks = TaskSupervisor::new(TaskMode::Test, stopping);
    let view: Arc<dyn PolicyView> = Arc::new(SwappedView::default());
    let versions = Arc::new(PolicyVersionBoard::new());
    let status = Arc::new(PodStatus::new());

    spawn_writer(
        &mut tasks,
        None,
        Arc::clone(&view),
        Arc::clone(&versions),
        Arc::clone(&status),
    );
    assert!(tasks.is_empty());

    spawn_writer(&mut tasks, Some(&scratch.file()), view, versions, status);
    assert_eq!(tasks.len(), 1);
    assert_eq!(WRITER_TASK, "gateway-supergraph-file");
}

#[tokio::test]
async fn the_composition_root_starts_the_writer_over_the_policy_of_the_pod() {
    let scratch = Scratch::new();
    let (_stop, stopping) = watch::channel(false);
    let mut tasks = TaskSupervisor::new(TaskMode::Test, stopping);
    let policy = PolicyAdapters::with(
        Arc::new(FakePolicyBootstrapLog::with(Vec::new())),
        Arc::new(FakeBootClock::new()),
    );

    spawn_for(&mut tasks, None, &policy);
    assert!(tasks.is_empty());

    spawn_for(&mut tasks, Some(&scratch.file()), &policy);
    assert_eq!(tasks.len(), 1);
}

#[test]
fn the_writes_of_the_supergraph_file_are_logged_with_their_outcome() {
    let (recorder, _guard) = test_support::log::LogRecorder::install();

    let hash = ChunkId::new(&sha256("schema")).unwrap();
    super::log_written(Path::new("/s.graphql"), &hash);
    super::log_failed(
        Path::new("/s.graphql"),
        &hash,
        &std::io::Error::other("full"),
    );

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.message, line.fields))
        .collect();
    let expected = [
        (
            tracing::Level::INFO,
            "the supergraph file of the router was written".to_owned(),
            vec![
                ("metric".to_owned(), super::WRITES_METRIC.to_owned()),
                ("outcome".to_owned(), "written".to_owned()),
                ("hash".to_owned(), hash.as_str().to_owned()),
                ("file".to_owned(), "/s.graphql".to_owned()),
            ],
        ),
        (
            tracing::Level::INFO,
            "the supergraph file of the router holds this supergraph".to_owned(),
            vec![
                ("metric".to_owned(), super::INFO_METRIC.to_owned()),
                ("hash".to_owned(), hash.as_str().to_owned()),
            ],
        ),
        (
            tracing::Level::ERROR,
            "the supergraph file of the router could not be written; the pod is not ready until a write succeeds".to_owned(),
            vec![
("operation".to_owned(), "supergraph.write".to_owned()),
("dependency".to_owned(), "file_system".to_owned()),
("error.kind".to_owned(), "other".to_owned()),
                ("error".to_owned(), "full".to_owned()),
                ("metric".to_owned(), super::WRITES_METRIC.to_owned()),
                ("outcome".to_owned(), "failed".to_owned()),
                ("hash".to_owned(), hash.as_str().to_owned()),
                ("file".to_owned(), "/s.graphql".to_owned()),
            ],
        ),
    ];
    assert_eq!(lines, expected);
}
