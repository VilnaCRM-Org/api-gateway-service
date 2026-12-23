//! End-to-end suite: the Gherkin runner for the features of the repository.

#[cfg(test)]
mod administrator_policy;
#[cfg(test)]
mod events_topic;
#[cfg(test)]
mod federation_stack;
#[cfg(test)]
mod fence_pods;
#[cfg(test)]
mod gateway_federated;
#[cfg(test)]
mod gateway_proxy;
#[cfg(test)]
mod gateway_state;
#[cfg(test)]
mod gateway_streams;
#[cfg(test)]
mod service_accounts;
#[cfg(test)]
mod steps;
#[cfg(test)]
mod tokens;
#[cfg(test)]
mod world;

use cucumber::World as _;
use cucumber::gherkin::{Feature, Rule, Scenario};
use world::AppWorld;

/// The tag of the scenarios that run against the compose stack (Story 6.1 of issue #27).
const STACK_TAG: &str = "federation";

/// Whether a scenario runs in the default run: every scenario but those tagged `@federation`, on the
/// feature, the rule or the scenario. A `--tags` or `--name` filter on the command line replaces this
/// one, so `--tags @federation` selects exactly the scenarios against the stack.
fn in_default_run(feature: &Feature, rule: Option<&Rule>, scenario: &Scenario) -> bool {
    !feature
        .tags
        .iter()
        .chain(rule.iter().flat_map(|rule| &rule.tags))
        .chain(&scenario.tags)
        .any(|tag| tag == STACK_TAG)
}

#[tokio::main]
async fn main() {
    world::drop_leftover_databases().await;
    AppWorld::cucumber()
        .max_concurrent_scenarios(8)
        // Every skipped step fails the run, also in a scenario, rule or feature tagged `@allow.skipped`, which
        // the plain `fail_on_skipped()` would let pass (FR55).
        .fail_on_skipped_with(|_feature, _rule, _scenario| true)
        .after(|_feature, _rule, _scenario, _event, world| {
            Box::pin(async move {
                if let Some(world) = world {
                    // The final step of every scenario: the audit chain must still verify. A failed
                    // verification panics before the database is dropped, and
                    // `drop_leftover_databases` removes that database at the next start.
                    world.verify_audit_chain().await;
                    world.drop_database().await;
                }
            })
        })
        .filter_run_and_exit(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../features"),
            in_default_run,
        )
        .await;
}
