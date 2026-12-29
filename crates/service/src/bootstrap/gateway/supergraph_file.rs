//! The supergraph file of the router sidecar (ADR 0034, Story 3.9 of issue #27).
//!
//! Each gateway hands its own router exactly the supergraph it authorizes against: after the apply
//! thread publishes a snapshot whose supergraph hash differs from the last one written, the task of
//! [`spawn_writer`] writes the SDL to `GATEWAY_SUPERGRAPH_FILE`, off the request path and on a
//! blocking thread. The SDL goes to a temporary file in the same directory, which is then renamed
//! over the target, so the router never reads a partial file. A snapshot without a supergraph, or
//! no snapshot at all (a withdrawn, stale snapshot), leaves the file as it is.
//!
//! Every write is a log entry and counts in [`WRITES_METRIC`] by its `outcome` (`written` or
//! `failed`); [`INFO_METRIC`] carries the hash of the supergraph the file holds. A failed write
//! keeps the pod not ready (see [`PodStatus::mark_supergraph_file_failed`]) until a write
//! succeeds, and the next look at the published snapshot retries it.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iam_application::{PodStatus, PolicyVersionBoard};
use iam_domain::{ChunkId, PolicyVersion, PolicyView};
use shared_logging::{Dependency, DependencyFailure, log_failure};
use tokio::sync::watch;

use super::policy::PolicyAdapters;
use crate::bootstrap::TaskSupervisor;

/// The name of the task that writes the supergraph file.
pub const WRITER_TASK: &str = "gateway-supergraph-file";

/// The counter of the writes of the supergraph file, by `outcome`.
pub const WRITES_METRIC: &str = "iam_gateway_supergraph_file_writes_total";

/// The hash of the supergraph the file holds, as the label `hash`.
pub const INFO_METRIC: &str = "iam_gateway_supergraph_info";

/// How often the task looks at the published snapshot when no new version is announced: a snapshot
/// can be replaced at the same version, by a rebootstrap, and a failed write is retried.
const RECHECK_INTERVAL: Duration = Duration::from_secs(1);

/// What one look at the published snapshot did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// No snapshot is published, or it holds no supergraph: the file is left as it is.
    Nothing,
    /// The file already holds the supergraph of the snapshot.
    Unchanged,
    /// The supergraph of the snapshot replaced the file.
    Written,
    /// The write failed; the file is left as it was and the next look retries.
    Failed,
}

/// The writer of the supergraph file: its path, the status the readiness probe reads, and the
/// hash of the supergraph it wrote last.
#[derive(Debug)]
pub struct SupergraphFile {
    path: PathBuf,
    status: Arc<PodStatus>,
    written: Option<ChunkId>,
}

impl SupergraphFile {
    /// A writer of `path` that has written nothing yet.
    #[must_use]
    pub const fn new(path: PathBuf, status: Arc<PodStatus>) -> Self {
        Self {
            path,
            status,
            written: None,
        }
    }

    /// Writes the supergraph of the snapshot `view` publishes now, when its hash differs from the
    /// one written last.
    pub async fn refresh(&mut self, view: &dyn PolicyView) -> Refresh {
        let Some((hash, text)) = published_supergraph(view) else {
            return Refresh::Nothing;
        };
        if self.written.as_ref() == Some(&hash) {
            self.status.mark_supergraph_file_written();
            return Refresh::Unchanged;
        }
        let path = self.path.clone();
        let written = tokio::task::spawn_blocking(move || write_atomically(&path, text.as_bytes()))
            .await
            .map_err(io::Error::other)
            .and_then(std::convert::identity);
        match written {
            Ok(()) => self.record_written(hash),
            Err(error) => self.record_failed(&hash, &error),
        }
    }

    fn record_written(&mut self, hash: ChunkId) -> Refresh {
        log_written(&self.path, &hash);
        self.status.mark_supergraph_file_written();
        self.written = Some(hash);
        Refresh::Written
    }

    fn record_failed(&self, hash: &ChunkId, error: &io::Error) -> Refresh {
        log_failed(&self.path, hash, error);
        self.status.mark_supergraph_file_failed();
        Refresh::Failed
    }
}

/// The hash and text of the supergraph of the published snapshot, if it holds one.
fn published_supergraph(view: &dyn PolicyView) -> Option<(ChunkId, Arc<str>)> {
    let snapshot = view.current()?;
    let supergraph = snapshot.supergraph()?;
    Some((supergraph.hash.clone(), Arc::clone(&supergraph.text)))
}

/// Writes `contents` to a temporary file beside `path`, flushes it to disk and renames it over
/// `path`; a failed write removes the temporary file.
///
/// # Errors
///
/// The error of naming, writing or renaming the temporary file.
pub fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    let temporary = temporary_path(path)?;
    let written = write_synced(&temporary, contents).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        // log-policy: the caller logs why the file was not written, and the next write replaces it
        fs::remove_file(&temporary).unwrap_or_default();
    }
    written
}

/// The temporary file beside `path`: `.<file name>.tmp` in the same directory, so that the rename
/// stays on one file system.
fn temporary_path(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or_else(names_no_file)?;
    let mut temporary = OsString::from(".");
    temporary.push(name);
    temporary.push(".tmp");
    Ok(path.with_file_name(temporary))
}

fn names_no_file() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "GATEWAY_SUPERGRAPH_FILE names no file",
    )
}

fn write_synced(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Starts the writer of `GATEWAY_SUPERGRAPH_FILE` over the published snapshot of `policy`; no task
/// when the variable is empty or unset.
pub fn spawn_for(tasks: &mut TaskSupervisor, path: Option<&Path>, policy: &PolicyAdapters) {
    let view: Arc<dyn PolicyView> =
        Arc::<iam_infrastructure::ArcSwapPolicySnapshot>::clone(&policy.cell);
    spawn_writer(
        tasks,
        path,
        view,
        Arc::clone(&policy.versions),
        Arc::clone(&policy.status),
    );
}

/// Starts the writer of `path` over `view`, woken by the versions `versions` announces; no task
/// when `path` is `None`.
pub fn spawn_writer(
    tasks: &mut TaskSupervisor,
    path: Option<&Path>,
    view: Arc<dyn PolicyView>,
    versions: Arc<PolicyVersionBoard>,
    status: Arc<PodStatus>,
) {
    let Some(path) = path else {
        return;
    };
    let file = SupergraphFile::new(path.to_path_buf(), status);
    tasks.spawn(WRITER_TASK, move |stopping| {
        write_published(file, view, versions, stopping)
    });
}

/// The loop of the writer: look at the published snapshot, then wait for a newer version, the
/// recheck interval or the stop flag.
pub async fn write_published(
    mut file: SupergraphFile,
    view: Arc<dyn PolicyView>,
    versions: Arc<PolicyVersionBoard>,
    mut stopping: watch::Receiver<bool>,
) {
    loop {
        let seen = refresh_published(&mut file, view.as_ref()).await;
        let next = PolicyVersion::new(seen.value().saturating_add(1)).unwrap_or(seen);
        tokio::select! {
            _ = stopping.wait_for(|stop| *stop) => return,
            _ = versions.published_at_least(next) => {}
            () = tokio::time::sleep(RECHECK_INTERVAL) => {}
        }
    }
}

/// Looks at the published snapshot once; the version of the snapshot seen before the look, or
/// zero when none is published.
async fn refresh_published(file: &mut SupergraphFile, view: &dyn PolicyView) -> PolicyVersion {
    let seen = view
        .current()
        .map_or(PolicyVersion::ZERO, |snapshot| snapshot.version());
    file.refresh(view).await;
    seen
}

/// The values are computed before the macros: an expression inside the field list is evaluated
/// only when the event is enabled, so it stays out of the coverage of the tests that do not log.
fn log_written(path: &Path, hash: &ChunkId) {
    let file = path.display().to_string();
    let hash = hash.as_str();
    let (metric, outcome) = (WRITES_METRIC, "written");
    let message = "the supergraph file of the router was written";
    tracing::info!(metric, outcome, hash, file, "{message}");
    log_info(hash);
}

/// The hash of the supergraph the file holds, for [`INFO_METRIC`].
fn log_info(hash: &str) {
    let metric = INFO_METRIC;
    let message = "the supergraph file of the router holds this supergraph";
    tracing::info!(metric, hash, "{message}");
}

fn log_failed(path: &Path, hash: &ChunkId, error: &io::Error) {
    let file = path.display().to_string();
    let hash = hash.as_str();
    let (metric, outcome) = (WRITES_METRIC, "failed");
    let message = "the supergraph file of the router could not be written; the pod is not ready \
                   until a write succeeds";
    let failure = DependencyFailure::caused_by("supergraph.write", Dependency::FileSystem, error);
    log_failure!(ERROR, failure, message; metric, outcome, hash, file);
}

#[cfg(test)]
mod tests;
