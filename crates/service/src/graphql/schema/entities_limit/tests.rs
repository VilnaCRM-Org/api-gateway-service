use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
};
use async_graphql::{Request, Response, ServerResult, Value, Variables};
use async_trait::async_trait;
use serde_json::json;

use super::MAX_ENTITY_REPRESENTATIONS;
use crate::graphql::handler::CODE_VALIDATION_FAILED;
use crate::graphql::schema::{ApiSchema, builder};

const ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890cd";

const ENTITIES: &str = "query($representations: [_Any!]!) { \
    _entities(representations: $representations) { ... on Role { id } } }";

/// Counts the fields that the schema resolves.
#[derive(Clone, Default)]
struct ResolveCounter(Arc<AtomicUsize>);

impl ResolveCounter {
    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl ExtensionFactory for ResolveCounter {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

#[async_trait]
impl Extension for ResolveCounter {
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        next.run(ctx, info).await
    }
}

fn representations(count: usize) -> serde_json::Value {
    let role = json!({ "__typename": "Role", "id": ROLE });
    json!(vec![role; count])
}

/// Executes `request` on the served schema and counts the fields it resolves.
async fn execute(request: Request) -> (Response, usize) {
    let counter = ResolveCounter::default();
    let schema: ApiSchema = builder().extension(counter.clone()).finish();
    let response = schema.execute(request).await;
    (response, counter.count())
}

async fn execute_with(count: usize) -> (Response, usize) {
    let variables = Variables::from_json(json!({ "representations": representations(count) }));
    execute(Request::new(ENTITIES).variables(variables)).await
}

fn is_limit_error(response: &Response) -> bool {
    response.errors.iter().any(|error| {
        error.message.contains("entity representations")
            && error.path.is_empty()
            && error
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.get("code"))
                == Some(&Value::String(CODE_VALIDATION_FAILED.to_owned()))
    })
}

#[test]
fn the_cap_is_one_full_page_of_the_list_fields() {
    assert_eq!(MAX_ENTITY_REPRESENTATIONS, 100);
}

#[tokio::test]
async fn representations_over_the_cap_are_refused_before_any_resolver_runs() {
    let (response, resolved) = execute_with(MAX_ENTITY_REPRESENTATIONS + 1).await;

    assert!(is_limit_error(&response), "{:?}", response.errors);
    assert_eq!(response.errors.len(), 1);
    assert_eq!(response.data, Value::Null);
    assert_eq!(resolved, 0);
}

#[tokio::test]
async fn representations_at_the_cap_reach_the_resolvers() {
    let (response, resolved) = execute_with(MAX_ENTITY_REPRESENTATIONS).await;

    assert!(!is_limit_error(&response), "{:?}", response.errors);
    assert!(resolved > 0);
}

#[tokio::test]
async fn aliases_and_fragments_count_together_against_the_cap() {
    let half = representations(MAX_ENTITY_REPRESENTATIONS / 2 + 1).to_string();
    let half = half
        .replace("\"__typename\"", "__typename")
        .replace("\"id\"", "id");
    let query = format!(
        "query {{ __typename a: _entities(representations: {half}) {{ __typename }} \
         ... on Query {{ b: _entities(representations: {half}) {{ __typename }} }} }}"
    );

    let (response, resolved) = execute(Request::new(query)).await;

    assert!(is_limit_error(&response), "{:?}", response.errors);
    assert_eq!(resolved, 0);
}

#[tokio::test]
async fn a_fragment_spread_is_counted_once_even_when_it_repeats_or_cycles() {
    let query = "query($representations: [_Any!]!) { ...E ...E } \
        fragment E on Query { _entities(representations: $representations) { __typename } ...E }";
    let variables = Variables::from_json(json!({
        "representations": representations(MAX_ENTITY_REPRESENTATIONS / 2 + 1),
    }));

    let (response, _resolved) = execute(Request::new(query).variables(variables)).await;

    assert!(!is_limit_error(&response), "{:?}", response.errors);
    assert!(!response.errors.is_empty(), "validation refuses the cycle");
}

#[tokio::test]
async fn a_variable_default_counts_against_the_cap() {
    let many = representations(MAX_ENTITY_REPRESENTATIONS + 1).to_string();
    let many = many
        .replace("\"__typename\"", "__typename")
        .replace("\"id\"", "id");
    let query = format!(
        "query($representations: [_Any!]! = {many}) {{ \
         _entities(representations: $representations) {{ __typename }} }}"
    );

    let (response, resolved) = execute(Request::new(query)).await;

    assert!(is_limit_error(&response), "{:?}", response.errors);
    assert_eq!(resolved, 0);
}

#[tokio::test]
async fn a_missing_variable_and_a_single_representation_are_left_to_execution() {
    let missing = execute(Request::new(ENTITIES)).await.0;
    let single = execute(Request::new(format!(
        "{{ _entities(representations: {{ __typename: \"Role\", id: \"{ROLE}\" }}) {{ __typename }} }}"
    )))
    .await
    .0;

    assert!(!is_limit_error(&missing), "{:?}", missing.errors);
    assert!(
        !missing.errors.is_empty(),
        "execution refuses the missing variable"
    );
    assert!(!is_limit_error(&single), "{:?}", single.errors);
}

#[tokio::test]
async fn entities_without_representations_are_left_to_validation() {
    let (response, resolved) = execute(Request::new("{ _entities { __typename } }")).await;

    assert!(!is_limit_error(&response), "{:?}", response.errors);
    assert_eq!(response.errors.len(), 1);
    assert_eq!(resolved, 0);
}

#[tokio::test]
async fn a_document_that_does_not_parse_keeps_its_parse_error() {
    let (response, resolved) = execute(Request::new("{ _entities(")).await;

    assert!(!is_limit_error(&response), "{:?}", response.errors);
    assert_eq!(response.errors.len(), 1);
    assert_eq!(resolved, 0);
}

#[tokio::test]
async fn a_fragment_spread_over_the_cap_is_refused_before_any_resolver() {
    let query = "query($representations: [_Any!]!) { ...E } \
        fragment E on Query { _entities(representations: $representations) { __typename } }";
    let variables = Variables::from_json(json!({
        "representations": representations(MAX_ENTITY_REPRESENTATIONS + 1),
    }));

    let (response, resolved) = execute(Request::new(query).variables(variables)).await;

    assert!(is_limit_error(&response), "{:?}", response.errors);
    assert_eq!(resolved, 0);
}

#[tokio::test]
async fn a_fragment_spread_twice_is_counted_once() {
    let query = "query($representations: [_Any!]!) { ...E ...E } \
        fragment E on Query { _entities(representations: $representations) { __typename } }";
    let variables = Variables::from_json(json!({
        "representations": representations(MAX_ENTITY_REPRESENTATIONS / 2 + 1),
    }));

    let (response, _resolved) = execute(Request::new(query).variables(variables)).await;

    assert!(!is_limit_error(&response), "{:?}", response.errors);
}

#[tokio::test]
async fn a_spread_of_an_unknown_fragment_counts_nothing() {
    let query = "query($representations: [_Any!]!) { ...Missing \
        _entities(representations: $representations) { __typename } }";
    let variables = Variables::from_json(json!({
        "representations": representations(MAX_ENTITY_REPRESENTATIONS),
    }));

    let (response, _resolved) = execute(Request::new(query).variables(variables)).await;

    assert!(!is_limit_error(&response), "{:?}", response.errors);
    assert!(
        !response.errors.is_empty(),
        "validation refuses the unknown fragment"
    );
}
