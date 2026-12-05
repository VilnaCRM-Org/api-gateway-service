use async_graphql::{EmptySubscription, Request, Schema, Value, Variables};
use serde_json::json;

use super::{RegisterTrustedDocumentInput, RemoveTrustedDocumentInput};
use crate::error::IamError;
use crate::fixtures::{principal, recorded};
use crate::graphql::{IamMutation, IamQuery};
use crate::principal::Principal;
use crate::trusted_document_fixtures::{Answers, Asked, DOCUMENT, HASH, scenario};

type IamSchema = Schema<IamQuery, IamMutation, EmptySubscription>;

const REGISTER: &str = "mutation($input: RegisterTrustedDocumentInput!) { \
    registerTrustedDocument(input: $input) { hash clientName document createdBy createdAt } }";
const REMOVE: &str = "mutation($input: RemoveTrustedDocumentInput!) { \
    removeTrustedDocument(input: $input) { hash } }";
const LIST: &str = "query($first: Int, $after: String) { trustedDocuments(first: $first, \
    after: $after) { items { hash clientName } nextCursor } }";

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
    json!({ "input": { "hash": HASH, "clientName": "web-app", "document": DOCUMENT } })
}

#[tokio::test]
async fn a_registration_returns_the_stored_document() {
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
        json!({ "registerTrustedDocument": {
            "hash": HASH,
            "clientName": "web-app",
            "document": DOCUMENT,
            "createdBy": "system:startup",
            "createdAt": "1970-01-01T00:00:00.000000Z",
        } })
    );
    assert_eq!(recorded(&asked.registrations).len(), 1);
}

#[tokio::test]
async fn a_refused_registration_carries_the_code_of_its_problem() {
    let limit = Answers {
        register: Err(|| IamError::TrustedDocumentLimit),
        ..Answers::default()
    };
    let invalid = Answers {
        register: Err(|| IamError::invalid_property("document", "bad", "not_executable")),
        ..Answers::default()
    };

    let (conflict, _asked) = run(limit, Some(principal()), REGISTER, registration()).await;
    let (violation, _asked) = run(invalid, Some(principal()), REGISTER, registration()).await;
    let (anonymous, asked) = run(Answers::default(), None, REGISTER, registration()).await;

    assert_eq!(error_code(&conflict), Some(code("CONFLICT")));
    assert_eq!(error_code(&violation), Some(code("VALIDATION_FAILED")));
    assert_eq!(error_code(&anonymous), Some(code("UNAUTHENTICATED")));
    assert!(recorded(&asked.registrations).is_empty());
}

#[tokio::test]
async fn a_removal_returns_the_hash_and_an_unknown_hash_is_not_found() {
    let unknown = Answers {
        remove: Err(|| IamError::NotFound),
        ..Answers::default()
    };
    let input = json!({ "input": { "hash": HASH } });

    let (removed, asked) = run(Answers::default(), Some(principal()), REMOVE, input.clone()).await;
    let (missing, _asked) = run(unknown, Some(principal()), REMOVE, input.clone()).await;
    let (anonymous, _asked) = run(Answers::default(), None, REMOVE, input).await;

    assert_eq!(
        removed.data.into_json().unwrap(),
        json!({ "removeTrustedDocument": { "hash": HASH } })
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
        json!({ "first": 2 }),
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
        json!({ "trustedDocuments": {
            "items": [{ "hash": HASH, "clientName": "web-app" }],
            "nextCursor": HASH,
        } })
    );
    assert_eq!(recorded(&asked.lists)[0].limit, 2);
    assert_eq!(error_code(&too_large), Some(code("VALIDATION_FAILED")));
    assert_eq!(error_code(&anonymous), Some(code("UNAUTHENTICATED")));
}

#[tokio::test]
async fn the_default_page_has_thirty_documents() {
    let (_page, asked) = run(Answers::default(), Some(principal()), LIST, json!({})).await;

    assert_eq!(recorded(&asked.lists)[0].limit, 30);
}

#[test]
fn the_inputs_describe_their_hash() {
    let register = RegisterTrustedDocumentInput {
        hash: HASH.to_owned(),
        client_name: "web-app".to_owned(),
        document: DOCUMENT.to_owned(),
    };
    let remove = RemoveTrustedDocumentInput {
        hash: HASH.to_owned(),
    };

    assert!(format!("{register:?}").contains(HASH));
    assert!(format!("{remove:?}").contains(HASH));
}

#[test]
fn the_inputs_show_their_fields_in_debug_output() {
    let register = RegisterTrustedDocumentInput {
        hash: HASH.to_owned(),
        client_name: "web".to_owned(),
        document: DOCUMENT.to_owned(),
    };
    let remove = RemoveTrustedDocumentInput {
        hash: HASH.to_owned(),
    };

    assert!(format!("{register:?}").contains("client_name: \"web\""));
    assert!(format!("{remove:?}").contains(HASH));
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
        ("hash", text(HASH)),
        ("clientName", text("web")),
        ("document", text(DOCUMENT)),
    ]);

    let parsed = RegisterTrustedDocumentInput::parse(Some(register.clone())).unwrap();
    let removal = RemoveTrustedDocumentInput::parse(Some(object(&[("hash", text(HASH))]))).unwrap();

    assert_eq!(parsed.client_name, "web");
    assert_eq!(parsed.to_value(), register);
    assert_eq!(removal.to_value(), object(&[("hash", text(HASH))]));
    assert!(RegisterTrustedDocumentInput::parse(Some(Value::Boolean(true))).is_err());
    assert!(RemoveTrustedDocumentInput::parse(Some(Value::Boolean(true))).is_err());
    for field in ["hash", "clientName", "document"] {
        let mut fields = vec![
            ("hash", text(HASH)),
            ("clientName", text("web")),
            ("document", text(DOCUMENT)),
        ];
        fields.retain(|(name, _)| *name != field);
        fields.push((field, Value::Boolean(true)));
        assert!(
            RegisterTrustedDocumentInput::parse(Some(object(&fields))).is_err(),
            "{field}"
        );
    }
    assert!(
        RemoveTrustedDocumentInput::parse(Some(object(&[("hash", Value::Boolean(true))]))).is_err()
    );
}
