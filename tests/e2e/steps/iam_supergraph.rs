//! The steps of the supergraph composition scenarios: the subgraph registrations that a scenario
//! stores beforehand (they have no API before Story 3.7) and the active supergraph that an
//! activation leaves behind.

use cucumber::{given, then};

use crate::world::AppWorld;

/// Registers the service bound to `$1` as a subgraph with the routing URL
/// `http://{service}:4000/graphql` and counts the stored registration.
const REGISTER_SUBGRAPH: &str = "WITH registered AS ( \
     INSERT INTO iam_subgraphs (service, routing_url, created_at, updated_at) \
     VALUES ($1, 'http://' || $1 || ':4000/graphql', now(), now()) RETURNING service) \
     SELECT count(*) FROM registered";

/// The active supergraphs that name the graph of the service bound to `$1`.
const ACTIVE_SUPERGRAPH_WITH_GRAPH: &str = "SELECT count(*) FROM iam_supergraphs \
     WHERE active AND strpos(sdl, '@join__graph(name: \"' || $1 || '\"') > 0";

/// The active supergraphs stored in the policy version bound to `$1`.
const ACTIVE_SUPERGRAPH_OF_VERSION: &str =
    "SELECT count(*) FROM iam_supergraphs WHERE active AND policy_version = $1::text::bigint";

#[given(expr = "the service {string} is registered as a subgraph")]
async fn service_is_registered(world: &mut AppWorld, service: String) {
    assert_eq!(world.count(REGISTER_SUBGRAPH, &service).await, 1);
}

#[then(expr = "the active supergraph should compose the subgraph {string}")]
async fn supergraph_composes(world: &mut AppWorld, service: String) {
    assert_eq!(world.count(ACTIVE_SUPERGRAPH_WITH_GRAPH, &service).await, 1);
}

#[then("the policy version and the active supergraph should be those of the last activation")]
async fn unchanged_since_the_last_activation(world: &mut AppWorld) {
    let version = world
        .history()
        .iter()
        .rev()
        .filter(|reply| reply.status == 201)
        .find_map(|reply| reply.headers.get("iam-policy-version"))
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .expect("an earlier activation answered its policy version");
    assert_eq!(
        world.policy_epoch().await.version().value().to_string(),
        version
    );
    assert_eq!(world.count(ACTIVE_SUPERGRAPH_OF_VERSION, &version).await, 1);
}
