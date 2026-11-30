//! Fail-closed behaviour of the public pipeline under injected faults (Story 16.3, FR-13, NFR-14,
//! NFR-15): whatever fails, the answer to a proxied request is a denial, a 503 or a 4xx, or a 5xx
//! of the forwarding step, and never an allow; with the control plane and the rate-limit store
//! gone, a fresh snapshot keeps deciding and forwarding.
//!
//! The faults are injected in process on the production pipeline, so the suite needs no compose
//! service. The faults of the policy log that only the compose broker can produce are in
//! `gateway_bootstrap` and `derived_state`; their effect on a request is the fenced pod and the
//! pod without a snapshot of this suite.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::response::{IntoResponse as _, Response};
use axum::routing::get;
use iam_domain::{ForwardError, UpstreamForwarder, UpstreamTarget};
use rstest::rstest;
use test_support::gateway_snapshot::CountingPolicyView;
use test_support::seed::TestRng;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

use super::proxy::proxy_over;
use super::{
    EXPIRED, GOOD, Gateway, HARD_BOUND, HOST, INVALID, OTHER, REVOKED, UpstreamHeld, gateway,
    gateway_over, pipeline_over, request, send, snapshot, snapshot_registering,
};

mod relay;

/// A fault that a request meets on its way through the pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The proof of freshness is older than the hard bound.
    StaleProof,
    /// The pod was fenced, as after a mismatch of the derived state.
    FencedPod,
    /// The pod holds no snapshot, as before its bootstrap or while it re-bootstraps.
    NoSnapshot,
    /// The route points at an upstream that the snapshot lacks.
    UpstreamMissing,
    /// The path breaks the path rule.
    MalformedPath,
    /// The path is longer than 2048 bytes.
    OversizedPath,
    /// No credential.
    NoToken,
    /// A credential that fails verification.
    InvalidToken,
    /// An expired credential.
    ExpiredToken,
    /// A credential of a revoked session.
    RevokedSession,
    /// A subject without the key of the route.
    MissingPermission,
    /// A path that no route matches.
    UnknownRoute,
}

const ALL: [Fault; 12] = [
    Fault::StaleProof,
    Fault::FencedPod,
    Fault::NoSnapshot,
    Fault::UpstreamMissing,
    Fault::MalformedPath,
    Fault::OversizedPath,
    Fault::NoToken,
    Fault::InvalidToken,
    Fault::ExpiredToken,
    Fault::RevokedSession,
    Fault::MissingPermission,
    Fault::UnknownRoute,
];

/// The gateway with `fault` injected and the request that meets it.
fn inject(fault: Fault) -> (Gateway, Request<Body>) {
    let path = "/api/users/1";
    let mut rng = TestRng::from_env();
    match fault {
        Fault::StaleProof => {
            let gateway = gateway();
            gateway
                .clock
                .advance(HARD_BOUND.saturating_add(Duration::from_millis(1)));
            (gateway, request(path, Some(GOOD)))
        }
        Fault::FencedPod => {
            let gateway = gateway();
            gateway.freshness.invalidate();
            (gateway, request(path, Some(GOOD)))
        }
        Fault::NoSnapshot => (
            gateway_over(CountingPolicyView::empty(), false),
            request(path, Some(GOOD)),
        ),
        Fault::UpstreamMissing => (
            gateway_over(
                CountingPolicyView::serving(snapshot_registering(&mut rng, true, UpstreamHeld::No)),
                false,
            ),
            request(path, Some(GOOD)),
        ),
        Fault::MalformedPath => (gateway(), request("/api/users/a%2Fb", Some(GOOD))),
        Fault::OversizedPath => {
            let long = format!("/api/users/{}", "a".repeat(2_048));
            (gateway(), request(&long, Some(GOOD)))
        }
        Fault::NoToken => (gateway(), request(path, None)),
        Fault::InvalidToken => (gateway(), request(path, Some(INVALID))),
        Fault::ExpiredToken => (gateway(), request(path, Some(EXPIRED))),
        Fault::RevokedSession => (gateway(), request(path, Some(REVOKED))),
        Fault::MissingPermission => (gateway(), request(path, Some(OTHER))),
        Fault::UnknownRoute => (gateway(), request("/api/nothing", Some(GOOD))),
    }
}

fn refused(status: StatusCode) -> bool {
    status.is_client_error() || status.is_server_error()
}

#[tokio::test]
async fn no_injected_fault_ends_in_an_allow_and_none_reaches_an_upstream() {
    let mut allowed = Vec::new();
    let mut statuses = Vec::new();
    for fault in ALL {
        let (gateway, request) = inject(fault);

        let status = send(&gateway, request).await.status();

        statuses.push((fault, status));
        if !refused(status) || !gateway.forwarder.seen().is_empty() {
            allowed.push((fault, status));
        }
    }

    assert_eq!(statuses.len(), ALL.len());
    assert_eq!(allowed, []);
}

#[rstest]
#[case::stale_proof(Fault::StaleProof)]
#[case::fenced_pod(Fault::FencedPod)]
#[case::no_snapshot(Fault::NoSnapshot)]
#[tokio::test]
async fn a_pod_that_cannot_prove_its_policy_is_fresh_answers_503(#[case] fault: Fault) {
    let (gateway, request) = inject(fault);

    let response = send(&gateway, request).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(gateway.forwarder.seen(), []);
}

#[rstest]
#[case::malformed(Fault::MalformedPath)]
#[case::oversized(Fault::OversizedPath)]
#[tokio::test]
async fn malformed_and_oversized_input_is_a_400_and_reaches_no_upstream(#[case] fault: Fault) {
    let (gateway, request) = inject(fault);

    let response = send(&gateway, request).await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(gateway.forwarder.seen(), []);
}

#[rstest]
#[case::not_sent(ForwardError::NotSent)]
#[case::connect_timeout(ForwardError::ConnectTimeout)]
#[case::response_timeout(ForwardError::ResponseTimeout)]
#[case::overloaded(ForwardError::Overloaded)]
#[case::no_endpoint(ForwardError::NoEndpoint)]
#[case::body_too_large(ForwardError::BodyTooLarge)]
#[case::upstream(ForwardError::Upstream)]
#[tokio::test]
async fn every_failure_of_the_forwarding_step_is_a_refusal_and_never_a_success(
    #[case] error: ForwardError,
) {
    let mut rng = TestRng::from_env();
    let view = Arc::new(CountingPolicyView::serving(snapshot(&mut rng, true)));
    let (router, _clock, _freshness) = pipeline_over(&view, Arc::new(Failing(error)), None);

    let response = router
        .oneshot(request("/api/users/1", Some(GOOD)))
        .await
        .unwrap();

    assert!(refused(response.status()), "{}", response.status());
}

/// A forwarder that fails every request with its error.
#[derive(Debug)]
struct Failing(ForwardError);

#[async_trait::async_trait]
impl UpstreamForwarder for Failing {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        _target: UpstreamTarget,
        _request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        Err(self.0)
    }
}

#[tokio::test]
async fn a_panic_in_the_request_task_is_a_refusal_and_the_next_request_is_still_decided() {
    let mut rng = TestRng::from_env();
    let panicking = gateway_over(CountingPolicyView::serving(snapshot(&mut rng, true)), true);

    let first = send(&panicking, request("/api/users/1", Some(GOOD))).await;
    let denied = send(&panicking, request("/api/users/1", Some(OTHER))).await;
    let again = send(&panicking, request("/api/users/1", Some(GOOD))).await;

    assert_eq!(first.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert_eq!(again.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake User service on a free loopback port"
)]
async fn user_service() -> SocketAddr {
    let router = Router::new().route(
        "/api/users/{id}",
        get(async || (StatusCode::CREATED, "user").into_response()),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(tokio::spawn(
        async move { axum::serve(listener, router).await },
    ));
    address
}

#[tokio::test]
async fn with_the_control_plane_stores_stopped_a_fresh_snapshot_keeps_deciding_and_forwarding() {
    // The pipeline holds no handle to PostgreSQL, `iam-control` or Valkey: what it needs is the
    // snapshot, the proof and the User service routes.
    let address = user_service().await;
    let mut rng = TestRng::from_env();
    let (router, clock) = proxy_over(address, snapshot(&mut rng, true));

    let mut statuses = Vec::new();
    for token in [GOOD, OTHER, INVALID] {
        let response = router
            .clone()
            .oneshot(
                Request::get("/api/users/42")
                    .header("host", HOST)
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        statuses.push(response.status());
    }
    clock.advance(HARD_BOUND.saturating_add(Duration::from_millis(1)));
    let stale = router
        .oneshot(
            Request::get("/api/users/42")
                .header("host", HOST)
                .header(AUTHORIZATION, format!("Bearer {GOOD}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        statuses,
        [
            StatusCode::CREATED,
            StatusCode::FORBIDDEN,
            StatusCode::UNAUTHORIZED
        ]
    );
    assert_eq!(stale.status(), StatusCode::SERVICE_UNAVAILABLE);
}
