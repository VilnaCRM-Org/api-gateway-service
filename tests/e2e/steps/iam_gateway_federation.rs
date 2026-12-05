//! The steps of the federated gateway scenarios (Story 5.4 of issue #27): the federated route
//! `POST /graphql` of an in-process gateway over the golden supergraph, which forwards allowed
//! requests to a fake router, and what that router received.

use cucumber::gherkin::Step;
use cucumber::{given, then, when};

use crate::gateway_federated::FederatedGateway;
use crate::world::AppWorld;

fn doc_string(step: &Step) -> &str {
    step.docstring
        .as_deref()
        .expect("the step has a doc string")
}

#[given(expr = "a federated gateway route whose subject holds the key {string}")]
fn federated_route(world: &mut AppWorld, key: String) {
    world.federated_keys = Some(vec![key]);
}

#[given("a federated gateway route whose subject holds no key")]
fn federated_route_without_keys(world: &mut AppWorld) {
    world.federated_keys = Some(Vec::new());
}

#[when("the federated subject posts to the federated route:")]
async fn subject_posts(world: &mut AppWorld, step: &Step) {
    world
        .send_through_federated_gateway(true, doc_string(step))
        .await;
}

#[when("a client without a token posts to the federated route:")]
async fn anonymous_posts(world: &mut AppWorld, step: &Step) {
    world
        .send_through_federated_gateway(false, doc_string(step))
        .await;
}

#[then(expr = "the fake router should have received {int} request(s)")]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn router_received(world: &mut AppWorld, expected: usize) {
    let gateway = world.federated.as_ref().expect("the gateway was started");
    assert_eq!(gateway.router_calls().len(), expected);
}

#[then(
    "every request of the fake router carried the original body, the identity headers and the bearer token over one connection:"
)]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn router_saw_the_request(world: &mut AppWorld, step: &Step) {
    let gateway = world.federated.as_ref().expect("the gateway was started");
    let calls = gateway.router_calls();
    let first = calls.first().expect("the router was called");
    for call in &calls {
        assert_eq!(call.body, doc_string(step).as_bytes());
        assert_eq!(
            call.headers["x-iam-subject"],
            FederatedGateway::subject_id()
        );
        assert_eq!(call.headers["x-iam-policy-version"], "7");
        assert_eq!(call.headers["authorization"], FederatedGateway::bearer());
        assert_eq!(call.peer, first.peer, "one pooled connection");
    }
}
