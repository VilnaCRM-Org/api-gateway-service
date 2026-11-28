//! The two gateway pods of the Sync-Fence scenarios (Story 13.4): two listeners on loopback that
//! answer `GET /internal/policy/applied` at once, as gateways that already enforce every version
//! do. Every application instance of the suite lists them as its static pods
//! (`SYNC_FENCE_POD_DISCOVERY=static`), so a write in `propagated` mode returns `complete` with two
//! pods acknowledged and no scenario waits for a pod that does not exist.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};

use axum::extract::Query;
use axum::routing::get;
use axum::{Json, Router};
use iam_infrastructure::StaticPodLister;
use serde_json::{Value, json};

use crate::gateway_proxy::bound;

/// The hard bound the pods report.
const HARD_BOUND_MS: u64 = 15_000;

/// The age of the freshness proof the pods report, in milliseconds.
const PROOF_AGE_MS: u64 = 120;

static ADDRESSES: OnceLock<[SocketAddr; 2]> = OnceLock::new();

/// The highest version any pod was asked to confirm, as the pods all report it as the version
/// they enforce; negative until one was asked.
static APPLIED: AtomicI64 = AtomicI64::new(-1);

/// The sockets of the pods that never answer, kept open for the life of the process.
static PAUSED: Mutex<Vec<std::net::TcpListener>> = Mutex::new(Vec::new());

/// The static pod list over the two listeners, which are started on the first call and live as
/// long as the process.
pub(crate) fn lister() -> StaticPodLister {
    let [first, second] = *ADDRESSES.get_or_init(start);
    StaticPodLister::parse(&format!("gateway-1={first},gateway-2={second}"))
        .expect("two valid static pods")
}

/// A pod that is asked to confirm a version has enforced it: it remembers the highest one.
async fn applied(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
    if let Some(version) = query
        .get("atLeast")
        .and_then(|version| version.parse::<i64>().ok())
    {
        APPLIED.fetch_max(version, Ordering::SeqCst);
    }
    Json(json!({"version": null, "pod": "gateway", "hardBoundMs": HARD_BOUND_MS}))
}

/// `GET /internal/freshness` of a gateway pod: the version it enforces and the age of its proof.
async fn freshness() -> Json<Value> {
    let applied = APPLIED.load(Ordering::SeqCst);
    Json(json!({
        "version": (applied >= 0).then_some(applied),
        "digest": null,
        "proofAgeMs": PROOF_AGE_MS,
        "hardBoundMs": HARD_BOUND_MS,
        "fresh": true,
    }))
}

/// The address of a pod that accepts connections and never answers, one per call.
pub(crate) async fn paused_pod() -> SocketAddr {
    let listener = bound().await.into_std().expect("a standard listener");
    let address = listener.local_addr().expect("a bound address");
    PAUSED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(listener);
    address
}

/// The static pod list of a scenario in which the second pod is the paused one at `paused`.
pub(crate) fn lister_with_paused_pod(paused: SocketAddr) -> StaticPodLister {
    let [first, _second] = *ADDRESSES.get_or_init(start);
    StaticPodLister::parse(&format!("gateway-1={first},gateway-2={paused}"))
        .expect("two valid static pods")
}

/// Starts both listeners on a thread of their own, so that no scenario runtime owns them, and
/// returns their addresses once they are bound.
fn start() -> [SocketAddr; 2] {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime for the fake pods");
        runtime.block_on(async move {
            let listeners = [bound().await, bound().await];
            let addresses = listeners
                .each_ref()
                .map(|listener| listener.local_addr().expect("a bound address"));
            sender
                .send(addresses)
                .expect("the suite waits for the addresses");
            for listener in listeners {
                let app = Router::new()
                    .route("/internal/policy/applied", get(applied))
                    .route("/internal/freshness", get(freshness));
                tokio::spawn(async move {
                    drop(axum::serve(listener, app).await);
                });
            }
            std::future::pending::<()>().await;
        });
    });
    receiver
        .recv()
        .expect("the fake pods report their addresses")
}
