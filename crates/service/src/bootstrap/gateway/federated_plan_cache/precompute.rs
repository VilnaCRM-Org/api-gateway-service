//! The precompute of the plans of trusted documents (Story 8.2 of issue #27, FR-23, FR-25,
//! NFR-18).
//!
//! The first request of a registered hash should be as fast as the second. After the apply thread
//! publishes a snapshot whose supergraph hash or set of trusted documents differs from the one
//! precomputed last, the task of [`spawn_precompute`] first reads the type graph of the new
//! supergraph on a blocking thread, whether or not the snapshot holds trusted documents, so that
//! no request parses it, and then plans every operation of every trusted document against the new
//! supergraph and inserts the plans into the plan cache, off the request path and without blocking
//! the apply thread, which only publishes. A snapshot that changes neither recomputes nothing.
//!
//! Each plan is stored under the key that a request for the document's hash produces (see
//! [`FederatedRequestAuthorizer::precompute`]). The documents are taken in hash order until their
//! operations would pass the capacity of the plan cache; the documents that do not fit are counted
//! and named in the one log entry of the run. The task yields after every operation, so the
//! request workers keep their share of the runtime, and it checks before every operation that the
//! published snapshot still has the supergraph and documents it is planning: a newer one ends the
//! run, and the next look starts over on it, finding the plans already made in the cache. The
//! parses are charged to no subject's parse budget.

use std::sync::Arc;
use std::time::Duration;

use iam_application::{
    FederatedRequestAuthorizer, GraphQlOperation, PolicyVersionBoard, Precomputed, operation_names,
};
use iam_domain::{ChunkId, PolicySnapshot, PolicyVersion, PolicyView};
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;

use crate::bootstrap::TaskSupervisor;

/// The name of the task that precomputes the plans.
pub const PRECOMPUTE_TASK: &str = "gateway-federated-plan-precompute";

/// How often the task looks at the published snapshot when no new version is announced: a snapshot
/// can be replaced at the same version, by a rebootstrap.
const RECHECK_INTERVAL: Duration = Duration::from_secs(1);

/// What a precompute depends on: the supergraph hash and the digest of the hashes of the trusted
/// documents, in hash order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint {
    supergraph: ChunkId,
    documents: [u8; 32],
}

impl Fingerprint {
    /// The fingerprint of `snapshot`; `None` when it holds no supergraph.
    fn of(snapshot: &dyn PolicySnapshot) -> Option<Self> {
        let supergraph = snapshot.supergraph()?.hash.clone();
        let mut hasher = Sha256::new();
        for (hash, _document) in snapshot.trusted_documents() {
            hasher.update(hash.as_str().as_bytes());
            hasher.update(b"\n");
        }
        Some(Self {
            supergraph,
            documents: hasher.finalize().into(),
        })
    }
}

/// The counts of one finished precompute.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// The operations whose plan was computed and cached.
    pub planned: usize,
    /// The operations whose plan the cache already held.
    pub cached: usize,
    /// The operations that could not be planned: refused by their analysis, or without a
    /// supergraph graph to plan against.
    pub unplanned: usize,
    /// The documents left out because their operations would pass the capacity of the cache.
    pub skipped: usize,
}

impl Summary {
    const fn count(&mut self, precomputed: Precomputed) {
        let counter = match precomputed {
            Precomputed::Planned => &mut self.planned,
            Precomputed::Cached => &mut self.cached,
            Precomputed::Refused | Precomputed::Skipped => &mut self.unplanned,
        };
        *counter = counter.saturating_add(1);
    }
}

/// What one look at the published snapshot did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// No snapshot is published, or it holds no supergraph: nothing is planned.
    Nothing,
    /// The supergraph and the documents are those precomputed last: nothing is planned again.
    Unchanged,
    /// The plans of the documents were precomputed.
    Precomputed(Summary),
    /// A newer snapshot, or the stop of the task, ended the run before its end.
    Superseded,
}

/// The precompute of the plans of the trusted documents through one authorizer.
#[derive(Debug)]
pub struct PlanPrecompute {
    authorizer: Arc<FederatedRequestAuthorizer>,
    capacity: usize,
    done: Option<Fingerprint>,
}

impl PlanPrecompute {
    /// A precompute that plans through `authorizer` at most `capacity` operations per supergraph,
    /// the capacity of its plan cache, and has planned nothing yet.
    #[must_use]
    pub fn new(authorizer: Arc<FederatedRequestAuthorizer>, capacity: u64) -> Self {
        Self {
            authorizer,
            capacity: usize::try_from(capacity).unwrap_or(usize::MAX),
            done: None,
        }
    }

    /// Precomputes the plans of the snapshot `view` publishes now, when its supergraph or its
    /// documents differ from those precomputed last; a run ends early when `stopping` turns true.
    pub async fn refresh(
        &mut self,
        view: &dyn PolicyView,
        stopping: &watch::Receiver<bool>,
    ) -> Refresh {
        let Some(snapshot) = view.current() else {
            return Refresh::Nothing;
        };
        let Some(fingerprint) = Fingerprint::of(snapshot.as_ref()) else {
            return Refresh::Nothing;
        };
        if self.done.as_ref() == Some(&fingerprint) {
            return Refresh::Unchanged;
        }
        self.authorizer.prepare(snapshot.as_ref()).await;
        let mut currency = Currency {
            view,
            stopping,
            fingerprint: &fingerprint,
            checked: snapshot.version(),
        };
        let Some(summary) = self.precompute(&snapshot, &mut currency).await else {
            return Refresh::Superseded;
        };
        log_precomputed(&fingerprint.supergraph, summary);
        self.done = Some(fingerprint);
        Refresh::Precomputed(summary)
    }

    /// The plans of every document of `snapshot` that fits the capacity; `None` when the run was
    /// superseded.
    async fn precompute(
        &self,
        snapshot: &Arc<dyn PolicySnapshot>,
        currency: &mut Currency<'_>,
    ) -> Option<Summary> {
        let mut summary = Summary::default();
        let mut room = self.capacity;
        for (_hash, document) in snapshot.trusted_documents() {
            let names = operation_names(document);
            let Some(left) = room.checked_sub(names.len()) else {
                summary.skipped = summary.skipped.saturating_add(1);
                continue;
            };
            room = left;
            self.document(snapshot, (document, names), currency, &mut summary)
                .await?;
        }
        Some(summary)
    }

    /// The plan of each operation of `document` named `names`; `None` when the run was
    /// superseded.
    async fn document(
        &self,
        snapshot: &Arc<dyn PolicySnapshot>,
        (document, names): (&str, Vec<Option<String>>),
        currency: &mut Currency<'_>,
        summary: &mut Summary,
    ) -> Option<()> {
        for operation_name in names {
            if !currency.holds() {
                return None;
            }
            let operations = [GraphQlOperation {
                document: document.to_owned(),
                operation_name,
            }];
            summary.count(self.authorizer.precompute(snapshot, &operations).await);
            tokio::task::yield_now().await;
        }
        Some(())
    }
}

/// Whether the published snapshot still has the fingerprint a run plans for.
struct Currency<'run> {
    view: &'run dyn PolicyView,
    stopping: &'run watch::Receiver<bool>,
    fingerprint: &'run Fingerprint,
    /// The last version found to have the fingerprint, so that it is computed once per version.
    checked: PolicyVersion,
}

impl Currency<'_> {
    /// Whether the task is not stopping and the published snapshot has the fingerprint: a newer
    /// snapshot with the same supergraph and documents keeps the run going.
    fn holds(&mut self) -> bool {
        if *self.stopping.borrow() {
            return false;
        }
        let Some(current) = self.view.current() else {
            return false;
        };
        if current.version() == self.checked {
            return true;
        }
        let same = Fingerprint::of(current.as_ref()).as_ref() == Some(self.fingerprint);
        if same {
            self.checked = current.version();
        }
        same
    }
}

/// Starts the precompute over the published snapshot of `view`, woken by the versions `versions`
/// announces.
pub fn spawn_precompute(
    tasks: &mut TaskSupervisor,
    precompute: PlanPrecompute,
    view: Arc<dyn PolicyView>,
    versions: Arc<PolicyVersionBoard>,
) {
    tasks.spawn(PRECOMPUTE_TASK, move |stopping| {
        precompute_published(precompute, view, versions, stopping)
    });
}

/// The loop of the task: precompute from the published snapshot, then wait for a newer version,
/// the recheck interval or the stop flag.
pub async fn precompute_published(
    mut precompute: PlanPrecompute,
    view: Arc<dyn PolicyView>,
    versions: Arc<PolicyVersionBoard>,
    mut stopping: watch::Receiver<bool>,
) {
    loop {
        let seen = view
            .current()
            .map_or(PolicyVersion::ZERO, |snapshot| snapshot.version());
        precompute.refresh(view.as_ref(), &stopping).await;
        let next = PolicyVersion::new(seen.value().saturating_add(1)).unwrap_or(seen);
        tokio::select! {
            _ = stopping.wait_for(|stop| *stop) => return,
            _ = versions.published_at_least(next) => {}
            () = tokio::time::sleep(RECHECK_INTERVAL) => {}
        }
    }
}

/// The one log entry of a finished run: a warning when documents were left out.
fn log_precomputed(supergraph: &ChunkId, summary: Summary) {
    if summary.skipped == 0 {
        log_complete(supergraph.as_str(), summary);
    } else {
        log_partial(supergraph.as_str(), summary);
    }
}

/// The values are computed before the macros: an expression inside the field list is evaluated
/// only when the event is enabled, so it stays out of the coverage of the tests that do not log.
fn log_complete(hash: &str, summary: Summary) {
    let Summary {
        planned,
        cached,
        unplanned,
        skipped,
    } = summary;
    tracing::info!(
        hash,
        planned,
        cached,
        unplanned,
        skipped,
        "the plans of the trusted documents were precomputed"
    );
}

fn log_partial(hash: &str, summary: Summary) {
    let Summary {
        planned,
        cached,
        unplanned,
        skipped,
    } = summary;
    tracing::warn!(
        hash,
        planned,
        cached,
        unplanned,
        skipped,
        "the plans of the trusted documents were precomputed up to the capacity of the plan cache; the skipped documents are planned on their first request"
    );
}

#[cfg(test)]
mod tests;
