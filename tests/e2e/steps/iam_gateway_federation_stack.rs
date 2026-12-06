//! The steps of the federated scenarios against the compose stack (Stories 6.1, 7.6 and 8.7 of
//! issue #27): `POST /graphql` on the public listener of the real gateway and its Hive Router
//! sidecar, the revocation, the activation of a stub SDL and the registration of a trusted document
//! in the IAM control plane, the same request sent through the gateways with and without the router
//! bypass, the call counter of the stub subgraph and the supergraph hash and the forwarded federated
//! requests on the gateways' `/metrics`. See [`crate::federation_stack`] for the variables that
//! name the stack.

use std::time::Duration;

use axum::http::Method;
use cucumber::gherkin::Step;
use cucumber::{given, then, when};
use serde_json::{Value, json};

use crate::federation_stack::{self, Caller, FederatedRoute, StackGateway};
use crate::world::{AppWorld, Reply};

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
    let reply = federation_stack::post_federated_until(
        FederatedRoute::Plain(StackGateway::WithBypass),
        Caller::Revocable,
        doc_string(step),
        401,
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

#[when("the federation reader posts to the trusted-documents-only stack route:")]
async fn reader_posts_to_trusted_only(world: &mut AppWorld, step: &Step) {
    let reply = federation_stack::post_federated_to(
        FederatedRoute::TrustedOnly,
        Caller::Reader,
        doc_string(step),
    )
    .await;
    world.remember_reply(reply);
}

#[given("the administrator registers the federated query as a trusted document:")]
async fn register_trusted_document(world: &mut AppWorld, step: &Step) {
    let document = doc_string(step).to_owned();
    let body = json!({"document": document, "clientName": "federation-e2e"}).to_string();
    let reply = federation_stack::iam(
        Method::PUT,
        &format!(
            "/api/trusted-documents/{}",
            federation_stack::sha256_hex(&document)
        ),
        Caller::Administrator,
        Some(&body),
    )
    .await;
    // 201 for a new document, 200 when an earlier run registered it already.
    assert!(
        matches!(reply.status, 200 | 201),
        "the registration answered {}: {}",
        reply.status,
        reply.body
    );
    world.stack.trusted_document = Some(document);
    world.remember_reply(reply);
}

fn trusted_document(world: &AppWorld) -> &str {
    world
        .stack
        .trusted_document
        .as_deref()
        .expect("a trusted document was registered")
}

#[when("the federation reader posts the trusted document inline to the federated stack route")]
async fn reader_posts_trusted_document_inline(world: &mut AppWorld) {
    let body = json!({"query": trusted_document(world)}).to_string();
    let reply = federation_stack::post_federated(Caller::Reader, &body).await;
    world.stack.inline_answer = Some(reply.clone());
    world.remember_reply(reply);
}

#[when(
    expr = "the federation reader posts only the hash of the trusted document to the {word} stack route until it answers {int} within {int} seconds"
)]
async fn reader_posts_trusted_hash(world: &mut AppWorld, route: String, status: u16, seconds: u64) {
    let route = match route.as_str() {
        "federated" => FederatedRoute::Plain(StackGateway::WithBypass),
        "trusted-documents-only" => FederatedRoute::TrustedOnly,
        other => panic!("no stack route `{other}`"),
    };
    let hash = federation_stack::sha256_hex(trusted_document(world));
    let body =
        json!({"extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}}}).to_string();
    let reply = federation_stack::post_federated_until(
        route,
        Caller::Reader,
        &body,
        status,
        Duration::from_secs(seconds),
    )
    .await;
    world.remember_reply(reply);
}

#[then("the data of the answer should equal the data of the inline answer")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn data_equals_inline_answer(world: &mut AppWorld) {
    let inline = world
        .stack
        .inline_answer
        .as_ref()
        .expect("the inline answer was remembered")
        .json();
    let answer = world.reply().json();
    let data = answer.get("data").filter(|data| !data.is_null());
    assert!(data.is_some(), "no data: {}", world.reply().body);
    assert_eq!(data, inline.get("data"), "{}", world.reply().body);
}

#[given("the federated request counts of both stack gateways are remembered")]
async fn remember_federated_requests(world: &mut AppWorld) {
    world.stack.federated_requests = Some((
        federation_stack::federated_requests(StackGateway::WithBypass).await,
        federation_stack::federated_requests(StackGateway::WithoutBypass).await,
    ));
}

#[when(
    "the federation reader posts to the federated stack route with and without the router bypass:"
)]
async fn reader_posts_both_ways(world: &mut AppWorld, step: &Step) {
    let body = doc_string(step);
    let bypassed = federation_stack::post_federated_to(
        FederatedRoute::Plain(StackGateway::WithBypass),
        Caller::Reader,
        body,
    )
    .await;
    let routed = federation_stack::post_federated_to(
        FederatedRoute::Plain(StackGateway::WithoutBypass),
        Caller::Reader,
        body,
    )
    .await;
    world.stack.bypass_answers = Some((bypassed.clone(), routed));
    world.remember_reply(bypassed);
}

/// The answers with and without the router bypass, as JSON, and a description of both for a
/// failing assertion.
fn bypass_answers(world: &AppWorld) -> (&Reply, &Reply, String) {
    let (bypassed, routed) = world
        .stack
        .bypass_answers
        .as_ref()
        .expect("the request was sent with and without the router bypass");
    let shown = format!(
        "with the bypass {} {}; without it {} {}",
        bypassed.status, bypassed.body, routed.status, routed.body
    );
    (bypassed, routed, shown)
}

#[then("both answers should have the same status, data and errors")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn same_status_data_and_errors(world: &mut AppWorld) {
    let (bypassed, routed, shown) = bypass_answers(world);
    let (left, right) = (bypassed.json(), routed.json());
    assert_eq!(bypassed.status, routed.status, "{shown}");
    assert!(left.get("data").is_some(), "no data: {shown}");
    assert_eq!(left.get("data"), right.get("data"), "{shown}");
    assert_eq!(left.get("errors"), right.get("errors"), "{shown}");
}

/// The `message`, `path` and `extensions.code` of an `errors` entry.
type ErrorIdentity = (Option<Value>, Option<Value>, Option<Value>);

/// The `message`, `path` and `extensions.code` of every `errors` entry of `answer`.
fn error_identities(answer: &Value) -> Vec<ErrorIdentity> {
    answer
        .get("errors")
        .and_then(Value::as_array)
        .map(|errors| {
            errors
                .iter()
                .map(|error| {
                    (
                        error.get("message").cloned(),
                        error.get("path").cloned(),
                        error.pointer("/extensions/code").cloned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[then("both answers should have the same status and errors by message, path and extensions code")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn same_status_and_errors(world: &mut AppWorld) {
    let (bypassed, routed, shown) = bypass_answers(world);
    let (left, right) = (
        error_identities(&bypassed.json()),
        error_identities(&routed.json()),
    );
    assert_eq!(bypassed.status, routed.status, "{shown}");
    assert!(!left.is_empty(), "no errors: {shown}");
    assert_eq!(left, right, "{shown}");
}

#[then(
    expr = "the gateway {word} the router bypass should have counted {int} more bypass and {int} more router requests"
)]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
async fn counted_federated_requests(world: &mut AppWorld, which: String, bypass: u64, router: u64) {
    let (gateway, before) = {
        let (with, without) = world
            .stack
            .federated_requests
            .expect("the federated request counts were remembered");
        match which.as_str() {
            "with" => (StackGateway::WithBypass, with),
            "without" => (StackGateway::WithoutBypass, without),
            other => panic!("no gateway `{other}` the router bypass"),
        }
    };
    let after = federation_stack::federated_requests(gateway).await;
    let expected = federation_stack::FederatedRequests {
        router: before.router.saturating_add(router),
        bypass: before.bypass.saturating_add(bypass),
    };
    assert_eq!(
        after, expected,
        "{gateway:?} counted {after:?} after {before:?}"
    );
}
