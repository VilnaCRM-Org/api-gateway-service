//! The steps of the merged `OpenAPI` document scenarios (ADR 0033): a request to a docs host of an
//! in-process public gateway built from the state rows of the scenario database, and the services
//! the tags of the merged document name.

use std::collections::BTreeSet;

use cucumber::{then, when};
use serde_json::Value;

use crate::world::AppWorld;

#[when(
    expr = "GET request is sent to {string} of the docs host {string} through the gateway built from the state rows"
)]
async fn get_from_docs_host(world: &mut AppWorld, path: String, host: String) {
    Box::pin(world.get_from_docs_host(&host, &path)).await;
}

#[then(expr = "the tags of the merged OpenAPI document should name exactly the services {string}")]
#[expect(
    clippy::needless_pass_by_value,
    reason = "cucumber fixes the step signature"
)]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "cucumber fixes the step signature"
)]
fn tags_name_services(world: &mut AppWorld, services: String) {
    let document = world.reply().json();
    let named: BTreeSet<&str> = document
        .pointer("/tags")
        .and_then(Value::as_array)
        .expect("the document has tags")
        .iter()
        .filter_map(|tag| tag.get("name").and_then(Value::as_str))
        .collect();
    let expected: BTreeSet<&str> = services.split(',').map(str::trim).collect();
    assert_eq!(named, expected, "body: {}", world.reply().body);
}
