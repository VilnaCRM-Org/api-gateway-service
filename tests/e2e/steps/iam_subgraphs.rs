//! The steps of the subgraph registration scenarios (Story 3.7): the stored registrations, the
//! active supergraph they compose and the audit records that name a subgraph.

use cucumber::then;
use serde_json::Value;

use crate::world::AppWorld;

/// The registrations of the service and routing URL bound to `$1` as `service|url`.
const REGISTRATION: &str = "SELECT count(*) FROM iam_subgraphs \
     WHERE service = split_part($1, '|', 1) AND routing_url = split_part($1, '|', 2)";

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
