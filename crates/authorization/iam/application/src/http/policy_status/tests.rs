//! Tests of the REST policy status and propagation wait.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use iam_domain::{FenceOutcome, LogEpoch, PolicyVersion, PublishedHead};
use serde_json::{Value, json};
use shared_domain::{CommandBus, QueryBus};
use test_support::bus::{FakeCommandBus, FakeQueryBus};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::request_digester::FakeRequestDigester;
use tower::ServiceExt as _;

use super::parse_policy_version;
use crate::error::IamError;
use crate::fixtures::principal;
use crate::http::{IamState, router};
use crate::query::get_policy_status::{GetPolicyStatusQuery, PodPolicyState, PolicyStatus};
use crate::query::get_policy_version_propagation::{
    GetPolicyVersionPropagationQuery, PolicyPropagation,
};

type Asked = Arc<Mutex<Vec<i64>>>;

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

fn status() -> PolicyStatus {
    PolicyStatus {
        committed_version: version(7),
        published: Some(PublishedHead {
            version: version(6),
            offset: 41,
        }),
        log_epoch: LogEpoch::new(3).unwrap(),
        outbox_age: Duration::from_secs(12),
        consumer_lag: Duration::ZERO,
        pods: vec![PodPolicyState {
            name: "gateway-1".to_owned(),
            applied_version: Some(version(6)),
            proof_age: Some(Duration::from_millis(250)),
        }],
    }
}

/// An app whose bus answers the status and the propagation; `failure` fails both, and a
/// propagation of a version above 9 is not published.
fn app(failure: Option<fn() -> IamError>) -> (Router, Asked) {
    let asked: Asked = Arc::default();
    let waits = Arc::clone(&asked);
    let queries = Arc::new(
        FakeQueryBus::answering(move |_query: GetPolicyStatusQuery| {
            failure.map_or_else(|| Ok(status()), |refuse| Err(refuse()))
        })
        .and_answering(move |query: GetPolicyVersionPropagationQuery| {
            waits
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(query.version);
            match failure {
                Some(refuse) => Err(refuse()),
                None if query.version > 9 => Err(IamError::invalid_property(
                    "version",
                    "The policy version is not published yet.",
                    "not_published",
                )),
                None => Ok(PolicyPropagation {
                    version: version(query.version),
                    outcome: FenceOutcome::new(1, 1),
                }),
            }
        }),
    );
    let command_bus: Arc<dyn CommandBus> = Arc::new(FakeCommandBus::unregistered());
    let query_bus: Arc<dyn QueryBus> = queries;
    let state = IamState {
        command_bus,
        query_bus,
        uuid_generator: Arc::new(SequenceUuidGenerator::starting_at(1)),
        clock: Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        request_digester: Arc::new(FakeRequestDigester),
    };
    let (routes, _document) = router::<IamState>().split_for_parts();
    (routes.with_state(state), asked)
}

fn get(uri: &str, authenticated: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    if authenticated {
        request.extensions_mut().insert(principal());
    }
    request
}

async fn answer(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn the_status_is_read_with_the_versions_the_ages_and_the_pods() {
    let (app, _asked) = app(None);

    let (status, body) = answer(app, get("/policy-status", true)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "committedVersion": 7,
            "publishedVersion": 6,
            "publishedOffset": 41,
            "logEpoch": 3,
            "outboxAgeMs": 12_000,
            "userEventsConsumerLagMs": 0,
            "pods": [{"name": "gateway-1", "appliedVersion": 6, "proofAgeMs": 250}],
        })
    );
}

#[tokio::test]
async fn a_status_that_cannot_be_read_is_a_503_problem() {
    let (app, _asked) = app(Some(|| IamError::PropagationUnavailable));

    let (status, body) = answer(app, get("/policy-status", true)).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["status"], 503);
}

#[tokio::test]
async fn a_status_without_a_caller_is_a_401_problem() {
    let (app, _asked) = app(None);

    let (status, _body) = answer(app, get("/policy-status", false)).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_published_version_is_waited_for_and_answered_with_its_pod_counts() {
    let (app, asked) = app(None);

    let (status, body) = answer(app, get("/policy-versions/4/propagation", true)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"policyVersion": 4, "status": "bounded", "podsAcknowledged": 1, "podsTimedOut": 1})
    );
    assert_eq!(*asked.lock().unwrap_or_else(PoisonError::into_inner), [4]);
}

#[tokio::test]
async fn a_version_that_is_not_published_is_a_422_problem() {
    let (app, _asked) = app(None);

    let (status, body) = answer(app, get("/policy-versions/10/propagation", true)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "version");
    assert_eq!(body["violations"][0]["code"], "not_published");
}

#[tokio::test]
async fn a_version_that_is_not_a_number_is_a_422_problem_without_a_wait() {
    let (app, asked) = app(None);

    let (status, body) = answer(app, get("/policy-versions/latest/propagation", true)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "version");
    assert!(
        asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
}

#[tokio::test]
async fn pods_that_cannot_be_listed_are_a_503_problem() {
    let (app, _asked) = app(Some(|| IamError::PropagationUnavailable));

    let (status, _body) = answer(app, get("/policy-versions/4/propagation", true)).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[test]
fn a_policy_version_is_a_whole_number_of_a_path() {
    assert_eq!(parse_policy_version("42").unwrap(), 42);
    assert!(matches!(
        parse_policy_version("4.2"),
        Err(IamError::Invalid(_))
    ));
}
