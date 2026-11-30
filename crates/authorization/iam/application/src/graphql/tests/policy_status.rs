use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_graphql::{EmptySubscription, Request, Schema, Value, Variables};
use iam_domain::{FenceOutcome, LogEpoch, PolicyVersion, PublishedHead};
use serde_json::json;
use shared_domain::{CommandBus, QueryBus};
use test_support::bus::{FakeCommandBus, FakeQueryBus};
use test_support::clock::FixedClock;
use test_support::id::SequenceUuidGenerator;
use test_support::request_digester::FakeRequestDigester;

use crate::error::IamError;
use crate::fixtures::principal;
use crate::graphql::{IamMutation, IamQuery};
use crate::http::IamState;
use crate::query::get_policy_status::{GetPolicyStatusQuery, PodPolicyState, PolicyStatus};
use crate::query::get_policy_version_propagation::{
    GetPolicyVersionPropagationQuery, PolicyPropagation,
};

type IamSchema = Schema<IamQuery, IamMutation, EmptySubscription>;

const STATUS: &str = "{ policyStatus { committedVersion publishedVersion publishedOffset logEpoch \
    outboxAgeMs userEventsConsumerLagMs pods { name appliedVersion proofAgeMs } } }";
const PROPAGATION: &str = "query($version: Int!) { policyVersionPropagation(policyVersion: $version) \
    { policyVersion status podsAcknowledged podsTimedOut } }";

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
        consumer_lag: Duration::from_secs(1),
        pods: vec![
            PodPolicyState {
                name: "gateway-1".to_owned(),
                applied_version: Some(version(6)),
                proof_age: Some(Duration::from_millis(250)),
            },
            PodPolicyState {
                name: "gateway-2".to_owned(),
                applied_version: None,
                proof_age: None,
            },
        ],
    }
}

/// A schema whose bus answers both queries; `failure` fails both, and a version above 9 is not
/// published. A version of 5 or less is complete and the others are bounded.
fn schema(failure: Option<fn() -> IamError>) -> IamSchema {
    let queries = Arc::new(
        FakeQueryBus::answering(move |_query: GetPolicyStatusQuery| {
            failure.map_or_else(|| Ok(status()), |refuse| Err(refuse()))
        })
        .and_answering(
            move |query: GetPolicyVersionPropagationQuery| match failure {
                Some(refuse) => Err(refuse()),
                None if query.version > 9 => Err(IamError::invalid_property(
                    "version",
                    "The policy version is not published yet.",
                    "not_published",
                )),
                None => Ok(PolicyPropagation {
                    version: version(query.version),
                    outcome: if query.version <= 5 {
                        FenceOutcome::new(2, 0)
                    } else {
                        FenceOutcome::new(1, 1)
                    },
                }),
            },
        ),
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
    Schema::build(IamQuery, IamMutation, EmptySubscription)
        .data(state)
        .finish()
}

async fn run(
    schema: &IamSchema,
    authenticated: bool,
    query: &str,
    variables: serde_json::Value,
) -> async_graphql::Response {
    let mut request = Request::new(query).variables(Variables::from_json(variables));
    if authenticated {
        request = request.data(Some(principal()));
    }
    schema.execute(request).await
}

fn error_code(response: &async_graphql::Response) -> Option<Value> {
    response
        .errors
        .first()
        .and_then(|error| error.extensions.as_ref())
        .and_then(|extensions| extensions.get("code"))
        .cloned()
}

fn code_of(name: &str) -> Value {
    Value::String(name.to_owned())
}

#[tokio::test]
async fn the_status_is_read_with_the_versions_the_ages_and_the_pods() {
    let response = run(&schema(None), true, STATUS, json!({})).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    assert_eq!(
        data["policyStatus"],
        json!({
            "committedVersion": 7,
            "publishedVersion": 6,
            "publishedOffset": 41,
            "logEpoch": 3,
            "outboxAgeMs": 12_000,
            "userEventsConsumerLagMs": 1_000,
            "pods": [
                {"name": "gateway-1", "appliedVersion": 6, "proofAgeMs": 250},
                {"name": "gateway-2", "appliedVersion": null, "proofAgeMs": null},
            ],
        })
    );
}

#[tokio::test]
async fn a_complete_wait_is_upper_case_with_the_pod_counts() {
    let response = run(&schema(None), true, PROPAGATION, json!({"version": 4})).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    assert_eq!(
        data["policyVersionPropagation"],
        json!({"policyVersion": 4, "status": "COMPLETE", "podsAcknowledged": 2, "podsTimedOut": 0})
    );
}

#[tokio::test]
async fn a_bounded_wait_names_the_pods_that_timed_out() {
    let response = run(&schema(None), true, PROPAGATION, json!({"version": 6})).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    assert_eq!(
        data["policyVersionPropagation"],
        json!({"policyVersion": 6, "status": "BOUNDED", "podsAcknowledged": 1, "podsTimedOut": 1})
    );
}

#[tokio::test]
async fn a_version_that_is_not_published_is_a_validation_failure() {
    let response = run(&schema(None), true, PROPAGATION, json!({"version": 10})).await;

    assert_eq!(error_code(&response), Some(code_of("VALIDATION_FAILED")));
}

#[tokio::test]
async fn a_state_that_cannot_be_read_is_service_unavailable() {
    let failing = schema(Some(|| IamError::PropagationUnavailable));

    let status = run(&failing, true, STATUS, json!({})).await;
    let wait = run(&failing, true, PROPAGATION, json!({"version": 4})).await;

    assert_eq!(error_code(&status), Some(code_of("SERVICE_UNAVAILABLE")));
    assert_eq!(error_code(&wait), Some(code_of("SERVICE_UNAVAILABLE")));
}

#[tokio::test]
async fn a_caller_that_is_not_authenticated_is_refused() {
    let status = run(&schema(None), false, STATUS, json!({})).await;
    let wait = run(&schema(None), false, PROPAGATION, json!({"version": 4})).await;

    assert_eq!(error_code(&status), Some(code_of("UNAUTHENTICATED")));
    assert_eq!(error_code(&wait), Some(code_of("UNAUTHENTICATED")));
}
