//! The steps of the subgraph registration scenarios (Stories 3.7, 8.3 and 8.4): the stored
//! registrations and their bindings, the active supergraph they compose, the bindings its manifest
//! publishes and the audit records that name a subgraph.

use cucumber::then;
use serde_json::Value;

use crate::world::AppWorld;

/// The registrations of the service and routing URL bound to `$1` as `service|url`.
const REGISTRATION: &str = "SELECT count(*) FROM iam_subgraphs \
     WHERE service = split_part($1, '|', 1) AND routing_url = split_part($1, '|', 2)";

/// The registrations of a service bound to an upstream at a path; the value holds the service,
/// the upstream and the path, separated by `|`.
const BOUND_REGISTRATION: &str = "SELECT count(*) FROM iam_subgraphs \
     WHERE service = split_part($1, '|', 1) AND upstream_id::text = split_part($1, '|', 2) \
     AND path = split_part($1, '|', 3)";

/// The registrations of the service bound to `$1`.
const REGISTRATIONS_OF_SERVICE: &str = "SELECT count(*) FROM iam_subgraphs WHERE service = $1";

/// The active supergraphs that name the graph of the service bound to `$1`.
const ACTIVE_SUPERGRAPH_WITH_GRAPH: &str = "SELECT count(*) FROM iam_supergraphs \
     WHERE active AND strpos(sdl, '@join__graph(name: \"' || $1 || '\"') > 0";

/// The active supergraphs whose SDL holds the text bound to `$1`.
const ACTIVE_SUPERGRAPH_WITH_TEXT: &str =
    "SELECT count(*) FROM iam_supergraphs WHERE active AND strpos(sdl, $1) > 0";

/// The stored supergraphs; `$1` is unused and only satisfies the bound value.
const SUPERGRAPHS: &str = "SELECT count(*) FROM iam_supergraphs WHERE $1::text IS NOT NULL";

/// The active supergraphs stored in the policy version bound to `$1`.
const ACTIVE_SUPERGRAPH_OF_VERSION: &str =
    "SELECT count(*) FROM iam_supergraphs WHERE active AND policy_version = $1::text::bigint";

/// The supergraph manifests of the current policy version that bind a graph to an upstream at a
/// path; the value holds the graph, the upstream and the path, separated by `|`.
const MANIFEST_BINDING: &str = "SELECT count(*) FROM iam_outbox \
     WHERE kind = 'state' AND record_key = 'supergraph/manifest' \
     AND policy_version = (SELECT version FROM iam_policy_epoch WHERE id = 1) \
     AND payload::jsonb -> 'bindings' -> split_part($1, '|', 1) ->> 'upstreamId' \
         = split_part($1, '|', 2) \
     AND payload::jsonb -> 'bindings' -> split_part($1, '|', 1) ->> 'path' = split_part($1, '|', 3)";

/// The supergraph manifests of the current policy version that bind the graph bound to `$1`.
const MANIFEST_BINDS_GRAPH: &str = "SELECT count(*) FROM iam_outbox \
     WHERE kind = 'state' AND record_key = 'supergraph/manifest' \
     AND policy_version = (SELECT version FROM iam_policy_epoch WHERE id = 1) \
     AND payload::jsonb -> 'bindings' -> $1 IS NOT NULL";

/// The supergraph manifests of the current policy version; `$1` is unused and only satisfies the
/// bound value.
const MANIFEST_OF_VERSION: &str = "SELECT count(*) FROM iam_outbox \
     WHERE kind = 'state' AND record_key = 'supergraph/manifest' AND $1::text IS NOT NULL \
     AND policy_version = (SELECT version FROM iam_policy_epoch WHERE id = 1)";

/// The committed audit records of an action whose target is a subgraph; the value holds both,
/// separated by `|`.
const RECORDS_FOR_SUBGRAPH: &str = "SELECT count(*) FROM iam_security_audit_events \
     WHERE outcome = 'committed' AND action = split_part($1, '|', 1) \
     AND target_type = 'subgraph' AND target_id = split_part($1, '|', 2)";

#[then(expr = "the service {string} should be registered with the routing URL {string}")]
async fn registered_with(world: &mut AppWorld, service: String, url: String) {
    let value = format!("{service}|{url}");
    assert_eq!(world.count(REGISTRATION, &value).await, 1);
}

#[then(expr = "the service {string} should be bound to the remembered upstream at {string}")]
async fn bound_to(world: &mut AppWorld, service: String, path: String) {
    let value = format!("{service}|{}|{path}", world.remembered_id());
    assert_eq!(world.count(BOUND_REGISTRATION, &value).await, 1);
}

#[then(expr = "the JSON pointer {string} should equal the remembered id")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "cucumber fixes the step signature"
)]
fn pointer_is_remembered_id(world: &mut AppWorld, pointer: String) {
    let json = world.reply().json();
    assert_eq!(
        json.pointer(&pointer).and_then(Value::as_str),
        Some(world.remembered_id()),
        "body: {json}"
    );
}

#[then(expr = "the service {string} should not be registered as a subgraph")]
async fn not_registered(world: &mut AppWorld, service: String) {
    assert_eq!(world.count(REGISTRATIONS_OF_SERVICE, &service).await, 0);
}

#[then(expr = "the active supergraph should not compose the subgraph {string}")]
async fn supergraph_lacks(world: &mut AppWorld, service: String) {
    assert_eq!(world.count(ACTIVE_SUPERGRAPH_WITH_GRAPH, &service).await, 0);
}

#[then(expr = "the active supergraph should route to {string}")]
async fn supergraph_routes_to(world: &mut AppWorld, url: String) {
    let text = format!("url: \"{url}\"");
    assert_eq!(world.count(ACTIVE_SUPERGRAPH_WITH_TEXT, &text).await, 1);
}

#[then(expr = "the store should hold {int} supergraph(s)")]
async fn supergraphs(world: &mut AppWorld, count: i64) {
    assert_eq!(world.count(SUPERGRAPHS, "").await, count);
}

#[then("the active supergraph should be stored in the current policy version")]
async fn supergraph_of_current_version(world: &mut AppWorld) {
    let version = world.policy_epoch().await.version().value().to_string();
    assert_eq!(world.count(ACTIVE_SUPERGRAPH_OF_VERSION, &version).await, 1);
}

#[then(
    expr = "the supergraph manifest of the current policy version should bind the graph {string} to the remembered upstream at {string}"
)]
async fn manifest_binds(world: &mut AppWorld, graph: String, path: String) {
    let value = format!("{graph}|{}|{path}", world.remembered_id());
    assert_eq!(world.count(MANIFEST_BINDING, &value).await, 1);
}

#[then(
    expr = "the supergraph manifest of the current policy version should not bind the graph {string}"
)]
async fn manifest_does_not_bind(world: &mut AppWorld, graph: String) {
    assert_eq!(world.count(MANIFEST_OF_VERSION, "").await, 1);
    assert_eq!(world.count(MANIFEST_BINDS_GRAPH, &graph).await, 0);
}

#[then(
    expr = "the audit log should hold {int} committed {string} record(s) for the subgraph {string}"
)]
async fn records_for_subgraph(world: &mut AppWorld, count: i64, action: String, service: String) {
    let value = format!("{action}|{service}");
    assert_eq!(world.count(RECORDS_FOR_SUBGRAPH, &value).await, count);
}

#[then("the REST and GraphQL subgraph registrations should be the same")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn registrations_are_the_same(world: &mut AppWorld) {
    let [.., rest, graphql] = world.history() else {
        panic!("the scenario sent fewer than two requests");
    };
    let from_graphql = graphql
        .json()
        .pointer("/data/registerSubgraph")
        .cloned()
        .unwrap_or(Value::Null);
    let rest = rest.json();
    assert!(rest.is_object(), "REST body: {rest}");
    assert_eq!(rest, from_graphql);
}
