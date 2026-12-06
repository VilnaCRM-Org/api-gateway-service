//! The steps of the federated scenarios against the compose stack (Story 6.1 of issue #27): `POST
//! /graphql` on the public listener of the real gateway and its Hive Router sidecar, the
//! revocation and the activation of a stub SDL in the IAM control plane, the call counter of the
//! stub subgraph and the supergraph hash on the gateway's `/metrics`. See
//! [`crate::federation_stack`] for the variables that name the stack.

use std::time::Duration;

use axum::http::Method;
use cucumber::gherkin::Step;
use cucumber::{given, then, when};
use serde_json::{Value, json};

use crate::federation_stack::{self, Caller};
use crate::world::AppWorld;

/// A stub SDL whose entity `Role` is keyed by `name`, while IAM keys it by `id`: it does not
/// compose with the active supergraph (`KEY_MISMATCH` on `Role`).
const NON_COMPOSING_STUB_SDL: &str = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.5", import: ["@key"])

type Query {
  projects: [Project!]!
}

type Project @key(fields: "id") {
  id: ID!
  ownerRole: Role
}

type Role @key(fields: "name", resolvable: false) {
  name: String!
}
"#;

fn doc_string(step: &Step) -> &str {
    step.docstring
        .as_deref()
        .expect("the step has a doc string")
}

async fn post(world: &mut AppWorld, caller: Caller, step: &Step) {
    let reply = federation_stack::post_federated(caller, doc_string(step)).await;
    world.remember_reply(reply);
}

#[when("the federation reader posts to the federated stack route:")]
async fn reader_posts(world: &mut AppWorld, step: &Step) {
    post(world, Caller::Reader, step).await;
}

#[when("a client without a token posts to the federated stack route:")]
async fn anonymous_posts(world: &mut AppWorld, step: &Step) {
    post(world, Caller::Anonymous, step).await;
}

#[when("the holder of the revocable session posts to the federated stack route:")]
async fn revocable_posts(world: &mut AppWorld, step: &Step) {
    post(world, Caller::Revocable, step).await;
}

#[when("a subject without the stub's keys posts to the federated stack route:")]
async fn subject_without_keys_posts(world: &mut AppWorld, step: &Step) {
    post(world, Caller::WithoutStubKeys, step).await;
}

#[when(
    expr = "the holder of the revocable session posts to the federated stack route until it is refused 401 within {int} seconds:"
)]
async fn revocable_posts_until_refused(world: &mut AppWorld, seconds: u64, step: &Step) {
    let reply = federation_stack::post_federated_until_unauthorized(
        Caller::Revocable,
        doc_string(step),
        Duration::from_secs(seconds),
    )
    .await;
    world.remember_reply(reply);
}

#[when("the administrator revokes the revocable session in IAM")]
async fn revoke_session(world: &mut AppWorld) {
    let (user, session) = federation_stack::revocable_session();
    let body = json!({"userId": user, "sessionIds": [session]}).to_string();
    let reply = federation_stack::iam(
        Method::POST,
        "/api/session-revocations",
        Caller::Administrator,
        Some(&body),
    )
    .await;
    // 201 once every gateway pod acknowledged the new policy version, 202 while the propagation is still
    // pending: the compose stack runs no fence of its pods, and the gateway learns the revocation from the
    // state topic either way.
    assert!(
        matches!(reply.status, 201 | 202),
        "the revocation answered {}: {}",
        reply.status,
        reply.body
    );
    world.remember_reply(reply);
}

#[when("the administrator uploads a stub SDL whose Role key differs from IAM's")]
async fn upload_non_composing_sdl(world: &mut AppWorld) {
    let body = json!({"service": "stub", "sdl": NON_COMPOSING_STUB_SDL}).to_string();
    let reply = federation_stack::iam(
        Method::POST,
        "/api/graphql-specs",
        Caller::Administrator,
        Some(&body),
    )
    .await;
    // 201 for a new version, 200 when an earlier run uploaded the same SDL already.
    assert!(
        matches!(reply.status, 200 | 201),
        "the upload answered {}: {}",
        reply.status,
        reply.body
    );
    let id = reply
        .json()
        .get("id")
        .and_then(Value::as_str)
        .expect("the upload answers the id of the version")
        .to_owned();
    world.stack.spec_id = Some(id);
    world.remember_reply(reply);
}

#[when("the administrator activates the uploaded stub SDL")]
async fn activate_uploaded_sdl(world: &mut AppWorld) {
    let id = world
        .stack
        .spec_id
        .clone()
        .expect("a stub SDL was uploaded");
    let reply = federation_stack::iam(
        Method::POST,
        &format!("/api/graphql-specs/{id}/permissions"),
        Caller::Administrator,
        Some("{}"),
    )
    .await;
    world.remember_reply(reply);
}

#[when("GET /ping is sent to the IAM control plane of the stack")]
async fn ping_iam(world: &mut AppWorld) {
    let reply = federation_stack::iam(Method::GET, "/ping", Caller::Anonymous, None).await;
    world.remember_reply(reply);
}

#[when("GET /ping is sent to the probe listener of the stack gateway")]
async fn ping_gateway(world: &mut AppWorld) {
    let reply = federation_stack::gateway_ping().await;
    world.remember_reply(reply);
}

#[given("the call count of the stub subgraph is remembered")]
async fn remember_stub_calls(world: &mut AppWorld) {
    world.stack.stub_calls = Some(federation_stack::stub_calls().await);
}

#[then("the call count of the stub subgraph should be unchanged")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
async fn stub_calls_unchanged(world: &mut AppWorld) {
    let before = world
        .stack
        .stub_calls
        .expect("the call count was remembered");
    assert_eq!(federation_stack::stub_calls().await, before);
}

#[given("the supergraph hash on the gateway's metrics is remembered")]
async fn remember_supergraph_hash(world: &mut AppWorld) {
    world.stack.supergraph_hash = Some(federation_stack::supergraph_hash().await);
}

#[then(
    expr = "the supergraph hash on the gateway's metrics should be unchanged {int} seconds later"
)]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
async fn supergraph_hash_unchanged(world: &mut AppWorld, seconds: u64) {
    let before = world
        .stack
        .supergraph_hash
        .clone()
        .expect("the supergraph hash was remembered");
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    assert_eq!(federation_stack::supergraph_hash().await, before);
}

#[then(
    "every project of the federated answer should carry its name and the name of its owner role"
)]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn projects_carry_both_subgraphs(world: &mut AppWorld) {
    let body = &world.reply().body;
    let answer = world.reply().json();
    let projects = answer
        .pointer("/data/projects")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("no data.projects: {body}"));
    assert!(!projects.is_empty(), "no project: {body}");
    for project in projects {
        assert!(
            project.get("name").and_then(Value::as_str).is_some(),
            "a project without its name (stub subgraph): {body}"
        );
        assert!(
            project
                .pointer("/ownerRole/name")
                .and_then(Value::as_str)
                .is_some(),
            "a project without the name of its owner role (IAM subgraph): {body}"
        );
    }
}
