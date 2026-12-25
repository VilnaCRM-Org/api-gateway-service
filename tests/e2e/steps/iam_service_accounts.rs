//! The steps of the scenarios whose caller is a workload of the cluster (Story 16.7).

use cucumber::given;

use crate::world::AppWorld;

#[given(expr = "the ServiceAccount {string} is the route registrar of the service {string}")]
async fn route_registrar(world: &mut AppWorld, account: String, service: String) {
    Box::pin(world.trust_route_registrar(&service, &account)).await;
}

#[given(expr = "a caller presenting the token of the ServiceAccount {string}")]
#[expect(
    clippy::needless_pass_by_value,
    reason = "cucumber fixes the step signature"
)]
fn caller_as_a_service_account(world: &mut AppWorld, account: String) {
    world.authenticate_as_service_account(&account);
}
