//! Valkey gone before the pod ever reached it (Story 16.3, NFR-14, FR-65): the store address
//! refuses connections and no stack service is involved. The rate limit falls back to the local
//! limiter and never becomes a 503, and the decision about who is authorized does not change.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use iam_domain::{BootClock, BootInstant, SubjectRef};
use shared_domain::Uuid;
use test_support::boot_clock::FakeBootClock;
use test_support::ready_peers::FakeReadyPeers;

use super::{
    GOOD, INVALID, OTHER, OTHER_USER, Wiring, pod_with, request, route_policy_with_burst, send,
    snapshot,
};

/// An address that nothing listens on.
const STOPPED_VALKEY: &str = "redis://127.0.0.1:1";

#[tokio::test]
async fn a_valkey_that_was_never_reachable_leaves_the_local_limiter_and_the_authorization_unchanged()
 {
    let snapshot = snapshot(&[route_policy_with_burst(3_000, 3_000)]).with_assignments(
        SubjectRef::user(Uuid::parse(OTHER_USER).unwrap()),
        Vec::new(),
    );
    let clock = Arc::new(FakeBootClock::starting_at(BootInstant::from_elapsed(
        Duration::from_secs(1_000),
    )));
    let boot_clock: Arc<dyn BootClock> = Arc::<FakeBootClock>::clone(&clock);
    let wiring = Wiring {
        boot_clock,
        peers: Arc::new(FakeReadyPeers::new(3)),
        store_timeout: Duration::from_millis(10),
        breaker_open_duration: Duration::from_secs(60),
    };
    let pod = pod_with(STOPPED_VALKEY, &snapshot, false, wiring).await;

    for _ in 0..20 {
        let with_key = send(&pod, request("/api/limited/1", Some(GOOD), None))
            .await
            .status();
        let without_key = send(&pod, request("/api/limited/1", Some(OTHER), None))
            .await
            .status();
        let refused = send(&pod, request("/api/limited/1", Some(INVALID), None))
            .await
            .status();

        assert!(
            with_key == StatusCode::OK || with_key == StatusCode::TOO_MANY_REQUESTS,
            "{with_key}"
        );
        assert_eq!(without_key, StatusCode::FORBIDDEN);
        assert_eq!(refused, StatusCode::UNAUTHORIZED);
        clock.advance(Duration::from_millis(50));
    }
}
