//! The decision listener under injected faults (Story 16.3, FR-13, NFR-14): a stale proof, a
//! policy version the pod has not applied, a credential that does not verify, malformed and
//! oversized bodies. Every answer is a refusal or a decision `deny`; none is an allow.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::{Gateway, HARD_BOUND, check, gateway, post, snapshot_granting};
use crate::authentication::test_keys::{TestKey, service_claims};

const SINGLE: &str = "/api/access-validations";
const BATCH: &str = "/api/access-validations/batch";

/// Whether an answer is a refusal, or a decision that denies every check it carries.
fn allows_nothing(status: StatusCode, body: &Value) -> bool {
    if status.is_client_error() || status.is_server_error() {
        return true;
    }
    let denied = |decision: &Value| decision["decision"] == "deny";
    body["results"].as_array().map_or_else(
        || denied(body),
        |results| !results.is_empty() && results.iter().all(denied),
    )
}

/// Posts raw `bytes` as `content_type` and returns the status.
async fn raw(gateway: &Gateway, token: &str, content_type: &str, bytes: Vec<u8>) -> StatusCode {
    gateway
        .app
        .clone()
        .oneshot(
            Request::post(SINGLE)
                .header(header::CONTENT_TYPE, content_type)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(bytes))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn no_injected_fault_makes_the_decision_api_answer_allow() {
    let key = TestKey::generate();
    let gateway = gateway(
        "decision-faults",
        &key,
        snapshot_granting(&["iam:validate:*"]),
    );
    let token = key.sign(&service_claims());
    let mut ahead = check("ahead");
    ahead["minPolicyVersion"] = json!(99);
    let garbage = json!({
        "credential": "not.a.token",
        "service": "orders",
        "permissions": ["rest:orders:GET /api/orders"],
        "requestId": "garbage",
    });
    let mut answers = Vec::new();
    answers.push(post(&gateway, SINGLE, &token, &ahead).await);
    answers.push(post(&gateway, SINGLE, &token, &garbage).await);
    answers.push(post(&gateway, SINGLE, &token, &check("fresh")).await);
    gateway
        .boot
        .advance(HARD_BOUND.saturating_add(Duration::from_millis(1)));
    answers.push(post(&gateway, SINGLE, &token, &check("stale")).await);
    answers.push(
        post(
            &gateway,
            BATCH,
            &token,
            &json!({ "checks": [check("a"), check("b")] }),
        )
        .await,
    );
    answers.push(post(&gateway, SINGLE, "not.a.service.token", &check("anonymous")).await);

    let offending: Vec<_> = answers
        .iter()
        .filter(|answer| !allows_nothing(answer.status, &answer.body))
        .map(|answer| (answer.status, answer.body.clone()))
        .collect();

    assert_eq!(answers.len(), 6);
    assert_eq!(offending, []);
}

#[tokio::test]
async fn malformed_and_oversized_bodies_are_refused_with_a_4xx() {
    let key = TestKey::generate();
    let gateway = gateway(
        "decision-faults-input",
        &key,
        snapshot_granting(&["iam:validate:*"]),
    );
    let token = key.sign(&service_claims());
    let oversized = json!({
        "credential": "x".repeat(8 * 1024 * 1024),
        "service": "orders",
        "permissions": ["rest:orders:GET /api/orders"],
        "requestId": "oversized",
    })
    .to_string()
    .into_bytes();

    let truncated = raw(
        &gateway,
        &token,
        "application/json",
        b"{\"credential\":".to_vec(),
    )
    .await;
    let not_json = raw(
        &gateway,
        &token,
        "application/json",
        b"\xff\xfe\x00".to_vec(),
    )
    .await;
    let wrong_type = raw(&gateway, &token, "text/plain", b"{}".to_vec()).await;
    let empty = raw(&gateway, &token, "application/json", Vec::new()).await;
    let huge = raw(&gateway, &token, "application/json", oversized).await;

    for status in [truncated, not_json, wrong_type, empty, huge] {
        assert!(status.is_client_error(), "{status}");
    }
}
