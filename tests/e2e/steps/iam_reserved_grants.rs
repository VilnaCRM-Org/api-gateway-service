//! The steps of the reserved-key grant scenarios: the callers whose keys come from roles that the
//! scenario itself grants and assigns, not from the in-memory scenario policy.

use cucumber::given;

use crate::world::AppWorld;

#[given("a caller authenticated as an administrator that lacks iam:grant:iam")]
fn caller_as_the_grant_limited_administrator(world: &mut AppWorld) {
    world.authenticate_as_grant_limited_administrator();
}

#[given(
    "a caller authenticated as an administrator that holds iam:grant:iam but not iam:upstream:credentials"
)]
fn caller_as_the_credentials_limited_administrator(world: &mut AppWorld) {
    world.authenticate_as_credentials_limited_administrator();
}

#[given(expr = "a caller authenticated as the service {string} through its assigned roles")]
#[expect(
    clippy::needless_pass_by_value,
    reason = "cucumber fixes the step signature"
)]
fn caller_as_a_service_of_assigned_roles(world: &mut AppWorld, service: String) {
    world.authenticate_as_service(&service);
}
