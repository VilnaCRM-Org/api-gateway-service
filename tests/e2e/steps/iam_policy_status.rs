//! The steps of the policy status and propagation scenarios (Story 13.7): a scenario without the
//! outbox relay, a gateway pod that never answers, and the committed policy version of the
//! scenario database.

use std::time::Duration;

use cucumber::{given, then, when};
use serde_json::Value;

use crate::world::AppWorld;

#[given("the outbox relay is stopped")]
fn relay_is_stopped(world: &mut AppWorld) {
    world.stop_relay();
}

#[given("the second gateway pod does not answer")]
async fn second_pod_does_not_answer(world: &mut AppWorld) {
    world.pause_second_pod().await;
}

#[when(expr = "{int} seconds pass")]
async fn seconds_pass(_world: &mut AppWorld, seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

#[when("the propagation of the committed policy version is requested over REST")]
async fn propagation_over_rest(world: &mut AppWorld) {
    let version = world.policy_epoch().await.version().value();
    world
        .send(
            "GET",
            &format!("/api/policy-versions/{version}/propagation"),
            None,
            "",
        )
        .await;
}

#[when("the propagation of the committed policy version is requested over GraphQL")]
async fn propagation_over_graphql(world: &mut AppWorld) {
    let version = world.policy_epoch().await.version().value();
    let query = format!(
        "{{ policyVersionPropagation(policyVersion: {version}) {{ policyVersion status podsAcknowledged podsTimedOut }} }}"
    );
    let body = serde_json::json!({ "query": query }).to_string();
    world
        .send("POST", "/api/graphql", Some("application/json"), &body)
        .await;
}

#[when(expr = "the propagation of the policy version {int} is requested over REST")]
async fn named_propagation_over_rest(world: &mut AppWorld, version: i64) {
    world
        .send(
            "GET",
            &format!("/api/policy-versions/{version}/propagation"),
            None,
            "",
        )
        .await;
}

#[when(expr = "the propagation of the policy version {int} is requested over GraphQL")]
async fn named_propagation_over_graphql(world: &mut AppWorld, version: i64) {
    let query = format!("{{ policyVersionPropagation(policyVersion: {version}) {{ status }} }}");
    let body = serde_json::json!({ "query": query }).to_string();
    world
        .send("POST", "/api/graphql", Some("application/json"), &body)
        .await;
}

#[then(expr = "the JSON pointer {string} should equal the committed policy version")]
async fn pointer_should_equal_the_committed_version(world: &mut AppWorld, pointer: String) {
    let committed = world.policy_epoch().await.version().value();
    assert_eq!(
        world.reply().json().pointer(&pointer).cloned(),
        Some(Value::from(committed)),
        "body: {}",
        world.reply().body
    );
}

#[then(expr = "the JSON pointer {string} should be at least the number {int}")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "cucumber fixes the step signature"
)]
fn pointer_should_be_at_least(world: &mut AppWorld, pointer: String, least: u64) {
    let value = world
        .reply()
        .json()
        .pointer(&pointer)
        .and_then(Value::as_u64);
    assert!(
        value.is_some_and(|value| value >= least),
        "{pointer} is {value:?}, not at least {least}: {}",
        world.reply().body
    );
}
