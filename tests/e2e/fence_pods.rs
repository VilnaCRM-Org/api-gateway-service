//! The two gateway pods of the Sync-Fence scenarios (Story 13.4): two listeners on loopback that
//! answer `GET /internal/policy/applied` at once, as gateways that already enforce every version
//! do. Every application instance of the suite lists them as its static pods
//! (`SYNC_FENCE_POD_DISCOVERY=static`), so a write in `propagated` mode returns `complete` with two
//! pods acknowledged and no scenario waits for a pod that does not exist.

use std::net::SocketAddr;
use std::sync::{OnceLock, mpsc};

use axum::routing::get;
use axum::{Json, Router};
use iam_infrastructure::StaticPodLister;
use serde_json::{Value, json};

use crate::gateway_proxy::bound;

/// The hard bound the pods report.
const HARD_BOUND_MS: u64 = 15_000;

static ADDRESSES: OnceLock<[SocketAddr; 2]> = OnceLock::new();

/// The static pod list over the two listeners, which are started on the first call and live as
/// long as the process.
pub(crate) fn lister() -> StaticPodLister {
    let [first, second] = *ADDRESSES.get_or_init(start);
    StaticPodLister::parse(&format!("gateway-1={first},gateway-2={second}"))
        .expect("two valid static pods")
}

async fn applied() -> Json<Value> {
    Json(json!({"version": null, "pod": "gateway", "hardBoundMs": HARD_BOUND_MS}))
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
                let app = Router::new().route("/internal/policy/applied", get(applied));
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
