use async_graphql::{EmptySubscription, Request, Schema, Value, Variables};
use iam_domain::{SubgraphBinding, SubgraphPath, UpstreamId};
use serde_json::json;

use super::{RegisterSubgraphInput, RemoveSubgraphInput};
use crate::error::IamError;
use crate::fixtures::{principal, recorded};
use crate::graphql::{IamMutation, IamQuery};
use crate::principal::Principal;
use crate::subgraph_fixtures::{
    Answers, Asked, ROUTING_URL, SERVICE, composition_failed, scenario, stored,
};

type IamSchema = Schema<IamQuery, IamMutation, EmptySubscription>;

const REGISTER: &str = "mutation($input: RegisterSubgraphInput!) { \
    registerSubgraph(input: $input) { service routingUrl upstreamId path createdAt updatedAt } }";
const REMOVE: &str = "mutation($input: RemoveSubgraphInput!) { \
    removeSubgraph(input: $input) { service } }";
const LIST: &str = "query($first: Int, $after: String) { subgraphs(first: $first, \
    after: $after) { items { service routingUrl } nextCursor } }";

async fn run(
    answers: Answers,
    caller: Option<Principal>,
    query: &str,
    variables: serde_json::Value,
) -> (async_graphql::Response, Asked) {
    let (state, _commands, _queries, asked) = scenario(answers);
    let schema: IamSchema = Schema::build(IamQuery, IamMutation, EmptySubscription)
        .data(state)
        .finish();
    let request = Request::new(query)
        .variables(Variables::from_json(variables))
        .data(caller);
    (schema.execute(request).await, asked)
}

fn error_code(response: &async_graphql::Response) -> Option<Value> {
    response
        .errors
        .first()
        .and_then(|error| error.extensions.as_ref())
        .and_then(|extensions| extensions.get("code"))
        .cloned()
}

fn code(name: &str) -> Value {
    Value::String(name.to_owned())
}

fn registration() -> serde_json::Value {
    json!({ "input": { "service": SERVICE, "routingUrl": ROUTING_URL } })
}

#[tokio::test]
async fn a_registration_returns_the_stored_registration() {
    let (response, asked) = run(
        Answers::default(),
        Some(principal()),
        REGISTER,
        registration(),
    )
    .await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({ "registerSubgraph": {
            "service": SERVICE,
            "routingUrl": ROUTING_URL,
            "upstreamId": null,
            "path": null,
            "createdAt": "1970-01-01T00:00:00.000000Z",
            "updatedAt": "1970-01-01T00:00:00.000000Z",
        } })
    );
    let sent = recorded(&asked.registrations);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].routing_url, ROUTING_URL);
    assert_eq!((sent[0].upstream_id, sent[0].path.clone()), (None, None));
}

const UPSTREAM: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

#[tokio::test]
async fn a_bound_registration_sends_and_returns_the_upstream_and_the_path() {
    let mut bound = stored();
    bound.binding = Some(SubgraphBinding {
        upstream_id: UpstreamId::parse(UPSTREAM).unwrap(),
        path: SubgraphPath::new("/api/graphql").unwrap(),
    });
    let answers = Answers {
        read: Ok(Some(bound)),
        ..Answers::default()
    };
    let variables = json!({ "input": {
        "service": SERVICE,
        "routingUrl": ROUTING_URL,
        "upstreamId": UPSTREAM,
        "path": "/api/graphql",
    } });

    let (response, asked) = run(answers, Some(principal()), REGISTER, variables).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = response.data.into_json().unwrap();
    assert_eq!(data["registerSubgraph"]["upstreamId"], UPSTREAM);
    assert_eq!(data["registerSubgraph"]["path"], "/api/graphql");
    let sent = recorded(&asked.registrations);
    assert_eq!(
        sent[0].upstream_id,
        Some(UpstreamId::parse(UPSTREAM).unwrap())
    );
    assert_eq!(sent[0].path.as_deref(), Some("/api/graphql"));
}

#[tokio::test]
async fn an_upstream_id_that_is_not_a_uuid_is_a_validation_failure() {
    let variables = json!({ "input": {
        "service": SERVICE,
        "routingUrl": ROUTING_URL,
        "upstreamId": "core",
    } });

    let (response, asked) = run(Answers::default(), Some(principal()), REGISTER, variables).await;

    assert_eq!(error_code(&response), Some(code("VALIDATION_FAILED")));
    assert!(recorded(&asked.registrations).is_empty());
}

#[tokio::test]
async fn a_refused_registration_carries_the_code_of_its_problem() {
    let refused = Answers {
        register: Err(composition_failed),
        ..Answers::default()
    };
    let invalid = Answers {
        register: Err(|| IamError::invalid_property("routingUrl", "bad", "format")),
        ..Answers::default()
    };
    let forbidden = Answers {
        register: Err(|| IamError::PermissionDenied),
        ..Answers::default()
    };
    let bad_service = json!({ "input": { "service": "Stub", "routingUrl": ROUTING_URL } });

    let (composition, _asked) = run(refused, Some(principal()), REGISTER, registration()).await;
    let (violation, _asked) = run(invalid, Some(principal()), REGISTER, registration()).await;
    let (denied, _asked) = run(forbidden, Some(principal()), REGISTER, registration()).await;
    let (service, unsent) = run(Answers::default(), Some(principal()), REGISTER, bad_service).await;
    let (anonymous, asked) = run(Answers::default(), None, REGISTER, registration()).await;

    assert_eq!(error_code(&composition), Some(code("VALIDATION_FAILED")));
    let errors = composition.errors[0]
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get("errors"))
        .cloned()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(errors[0]["code"], "KEY_MISMATCH");
    assert_eq!(error_code(&violation), Some(code("VALIDATION_FAILED")));
    assert_eq!(error_code(&denied), Some(code("FORBIDDEN")));
    assert_eq!(error_code(&service), Some(code("VALIDATION_FAILED")));
    assert!(recorded(&unsent.registrations).is_empty());
    assert_eq!(error_code(&anonymous), Some(code("UNAUTHENTICATED")));
    assert!(recorded(&asked.registrations).is_empty());
}

#[tokio::test]
async fn a_removal_returns_the_service_and_an_unknown_service_is_not_found() {
    let unknown = Answers {
        remove: Err(|| IamError::NotFound),
        ..Answers::default()
    };
    let input = json!({ "input": { "service": SERVICE } });

    let (removed, asked) = run(Answers::default(), Some(principal()), REMOVE, input.clone()).await;
    let (missing, _asked) = run(unknown, Some(principal()), REMOVE, input.clone()).await;
    let (anonymous, _asked) = run(Answers::default(), None, REMOVE, input).await;

    assert_eq!(
        removed.data.into_json().unwrap(),
        json!({ "removeSubgraph": { "service": SERVICE } })
    );
    assert_eq!(recorded(&asked.removals).len(), 1);
    assert_eq!(error_code(&missing), Some(code("NOT_FOUND")));
    assert_eq!(error_code(&anonymous), Some(code("UNAUTHENTICATED")));
}

#[tokio::test]
async fn a_list_returns_the_page_and_validates_its_size() {
    let (page, asked) = run(
        Answers::default(),
        Some(principal()),
        LIST,
        json!({ "first": 2, "after": "billing" }),
    )
    .await;
    let (too_large, _asked) = run(
        Answers::default(),
        Some(principal()),
        LIST,
        json!({ "first": 101 }),
    )
    .await;
    let (anonymous, _asked) = run(Answers::default(), None, LIST, json!({})).await;

    assert_eq!(
        page.data.into_json().unwrap(),
        json!({ "subgraphs": {
            "items": [{ "service": SERVICE, "routingUrl": ROUTING_URL }],
            "nextCursor": SERVICE,
        } })
    );
    assert_eq!(recorded(&asked.lists)[0].limit, 2);
    assert_eq!(error_code(&too_large), Some(code("VALIDATION_FAILED")));
    assert_eq!(error_code(&anonymous), Some(code("UNAUTHENTICATED")));
}

#[tokio::test]
async fn the_default_page_has_thirty_registrations() {
    let (_page, asked) = run(Answers::default(), Some(principal()), LIST, json!({})).await;

    assert_eq!(recorded(&asked.lists)[0].limit, 30);
}

#[test]
fn the_inputs_show_their_fields_in_debug_output() {
    let register = RegisterSubgraphInput {
        service: SERVICE.to_owned(),
        routing_url: ROUTING_URL.to_owned(),
        upstream_id: Some(async_graphql::ID::from(UPSTREAM)),
        path: Some("/api/graphql".to_owned()),
    };
    let remove = RemoveSubgraphInput {
        service: SERVICE.to_owned(),
    };

    assert!(format!("{register:?}").contains(ROUTING_URL));
    assert!(format!("{register:?}").contains("/api/graphql"));
    assert!(format!("{remove:?}").contains(SERVICE));
}

#[test]
fn the_inputs_are_read_from_graphql_objects_and_reject_other_values() {
    use async_graphql::{InputType as _, Name};

    let object = |fields: &[(&str, Value)]| {
        Value::Object(
            fields
                .iter()
                .map(|(name, value)| (Name::new(*name), value.clone()))
                .collect(),
        )
    };
    let text = |value: &str| Value::String(value.to_owned());
    let register = object(&[
        ("service", text(SERVICE)),
        ("routingUrl", text(ROUTING_URL)),
        ("upstreamId", text(UPSTREAM)),
        ("path", text("/api/graphql")),
    ]);
    let unbound = object(&[
        ("service", text(SERVICE)),
        ("routingUrl", text(ROUTING_URL)),
    ]);
    let removal = object(&[("service", text(SERVICE))]);

    let parsed = RegisterSubgraphInput::parse(Some(register.clone())).unwrap();
    let parsed_unbound = RegisterSubgraphInput::parse(Some(unbound)).unwrap();
    let removed = RemoveSubgraphInput::parse(Some(removal.clone())).unwrap();

    assert_eq!(parsed.routing_url, ROUTING_URL);
    assert_eq!(
        parsed.upstream_id.as_ref().map(|id| id.as_str()),
        Some(UPSTREAM)
    );
    assert_eq!(parsed.path.as_deref(), Some("/api/graphql"));
    assert_eq!(
        (parsed_unbound.upstream_id, parsed_unbound.path),
        (None, None)
    );
    assert_eq!(parsed.to_value(), register);
    assert_eq!(removed.to_value(), removal);
    assert!(RegisterSubgraphInput::parse(Some(Value::Boolean(true))).is_err());
    assert!(RemoveSubgraphInput::parse(Some(Value::Boolean(true))).is_err());
    for field in ["service", "routingUrl", "upstreamId", "path"] {
        let mut fields = vec![
            ("service", text(SERVICE)),
            ("routingUrl", text(ROUTING_URL)),
        ];
        fields.retain(|(name, _)| *name != field);
        fields.push((field, Value::Boolean(true)));
        assert!(
            RegisterSubgraphInput::parse(Some(object(&fields))).is_err(),
            "{field}"
        );
    }
    assert!(
        RemoveSubgraphInput::parse(Some(object(&[("service", Value::Boolean(true))]))).is_err()
    );
}
