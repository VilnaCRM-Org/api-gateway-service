//! The log of a proxied request whose upstream fails, written by the subscriber of the service:
//! nothing of the client, and why the upstream did not answer.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use iam_domain::{ForwardError, UpstreamForwarder, UpstreamTarget};
use test_support::gateway_snapshot::CountingPolicyView;
use test_support::seed::TestRng;
use tower::ServiceExt as _;

use super::proxy::proxy_over;
use super::{GOOD, HOST, pipeline_over, snapshot};
use crate::log_leaks::{OwnLog, assert_failed, assert_safe_and_clear, personal_request};
use crate::log_markers::{Marker, leaks};
use crate::support::silent_listener;

/// The credential of the signed-in caller and the session it belongs to.
const OWN: [Marker; 2] = [
    Marker("bearer token", GOOD),
    Marker("session id", "session-1"),
];

#[tokio::test]
async fn an_upstream_that_is_away_is_one_failure_with_its_cause_and_no_secret() {
    let log = OwnLog::install();
    let address = {
        let listener = silent_listener();
        listener.local_addr().unwrap()
    };
    let (router, _clock) = proxy_over(address, snapshot(&mut TestRng::from_env(), true));

    let response = router
        .oneshot(personal_request(HOST, "/api/users/1", GOOD))
        .await
        .unwrap();

    let lines = log.lines();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_safe_and_clear(&lines);
    assert_eq!(leaks(&OWN, &lines), Vec::<String>::new());
    assert_failed(
        &lines,
        ("upstream.forward", "upstream", "connection_refused"),
    );
    let failed: Vec<_> = lines
        .iter()
        .filter(|line| line["operation"] == "upstream.forward")
        .collect();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0]["target_service"], "platform/users-service");
    assert_eq!(failed[0]["attempt"], 1);
    assert!(failed[0]["duration_ms"].is_u64(), "{failed:?}");
}

/// A forwarder that panics with what the client sent.
#[derive(Debug)]
struct Panicking;

#[async_trait::async_trait]
impl UpstreamForwarder for Panicking {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        _target: UpstreamTarget,
        request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        tokio::time::sleep(Duration::ZERO).await;
        panic!("unexpected {:?} {:?}", request.uri(), request.headers());
    }
}

#[tokio::test]
async fn a_panic_with_values_of_the_client_shows_none_of_them() {
    let log = OwnLog::install();
    let view = Arc::new(CountingPolicyView::serving(snapshot(
        &mut TestRng::from_env(),
        true,
    )));
    let (router, _clock, _freshness) = pipeline_over(&view, Arc::new(Panicking), None);

    let response = router
        .oneshot(personal_request(HOST, "/api/users/1", GOOD))
        .await
        .unwrap();

    let lines = log.lines();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_safe_and_clear(&lines);
    assert_eq!(leaks(&OWN, &lines), Vec::<String>::new());
    assert!(lines.iter().any(|line| line["message"] == "panic"));
}
