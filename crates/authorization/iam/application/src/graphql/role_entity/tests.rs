use async_graphql::{EmptySubscription, Request, Schema, Value, Variables};
use serde_json::json;

use std::sync::atomic::Ordering;

use crate::access_guard_fixtures::{caller_check_over, counted_caller_check_over, refused_actions};
use crate::fixtures::{ROLE, principal};
use crate::graphql::{IamMutation, IamQuery};
use crate::role_permission_fixtures::{Answers, scenario};

type IamSchema = Schema<IamQuery, IamMutation, EmptySubscription>;

const IAM_SDL: &str = "type Query { role: Role roles: Role } type Role { id: ID }";

const ENTITIES: &str = "query($representations: [_Any!]!) { \
    _entities(representations: $representations) { ... on Role { id name } } }";

fn schema(answers: Answers) -> IamSchema {
    let (state, ..) = scenario(answers);
    Schema::build(IamQuery, IamMutation, EmptySubscription)
        .enable_federation()
        .data(state)
        .finish()
}

fn representations() -> Variables {
    representations_of(1)
}

/// `count` representations of the role.
fn representations_of(count: usize) -> Variables {
    let role = json!({ "__typename": "Role", "id": ROLE });
    Variables::from_json(json!({ "representations": vec![role; count] }))
}

/// The `_entities` request for the role, by a caller holding `grants` when `grants` is given.
fn entities(grants: Option<&[&str]>) -> Request {
    let request = Request::new(ENTITIES)
        .variables(representations())
        .data(Some(principal()));
    match grants {
        Some(grants) => request.data(caller_check_over(&[IAM_SDL], grants).0),
        None => request,
    }
}

fn error_code(response: &async_graphql::Response) -> Option<Value> {
    response
        .errors
        .first()
        .and_then(|error| error.extensions.as_ref())
        .and_then(|extensions| extensions.get("code"))
        .cloned()
}

fn code_of(name: &str) -> Value {
    Value::String(name.to_owned())
}

#[tokio::test]
async fn a_caller_that_may_read_roles_resolves_role_representations() {
    let response = schema(Answers::default())
        .execute(entities(Some(&["gql:iam:Query.role"])))
        .await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({ "_entities": [{ "id": ROLE, "name": "Billing" }] })
    );
}

#[tokio::test]
async fn a_caller_that_may_not_read_roles_gets_forbidden_and_no_role_data() {
    let response = schema(Answers::default())
        .execute(entities(Some(&["gql:iam:Query.roles"])))
        .await;

    assert_eq!(error_code(&response), Some(code_of("FORBIDDEN")));
    assert_eq!(response.data.into_json().unwrap(), json!(null));
}

#[tokio::test]
async fn a_request_without_the_caller_rule_gets_forbidden() {
    let response = schema(Answers::default()).execute(entities(None)).await;

    assert_eq!(error_code(&response), Some(code_of("FORBIDDEN")));
}

#[tokio::test]
async fn an_unauthenticated_caller_is_refused() {
    let request = Request::new(ENTITIES)
        .variables(representations())
        .data(caller_check_over(&[IAM_SDL], &["gql:iam:*"]).0);

    let response = schema(Answers::default()).execute(request).await;

    assert_eq!(error_code(&response), Some(code_of("UNAUTHENTICATED")));
}

#[tokio::test]
async fn an_unknown_role_resolves_to_null() {
    let answers = Answers {
        role: Ok(None),
        ..Answers::default()
    };

    let response = schema(answers)
        .execute(entities(Some(&["gql:iam:Query.role"])))
        .await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({ "_entities": [null] })
    );
}

#[tokio::test]
async fn a_refused_caller_is_decided_and_audited_once_for_every_representation() {
    let (check, recorded, reads) = counted_caller_check_over(&[IAM_SDL], &["gql:iam:Query.roles"]);
    let request = Request::new(ENTITIES)
        .variables(representations_of(5))
        .data(Some(principal()))
        .data(check);

    let response = schema(Answers::default()).execute(request).await;

    assert_eq!(error_code(&response), Some(code_of("FORBIDDEN")));
    assert_eq!(response.data.into_json().unwrap(), json!(null));
    assert_eq!(refused_actions(&recorded).len(), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_admitted_caller_resolves_every_representation_of_one_request() {
    let (check, recorded, reads) = counted_caller_check_over(&[IAM_SDL], &["gql:iam:Query.role"]);
    let request = Request::new(ENTITIES)
        .variables(representations_of(3))
        .data(Some(principal()))
        .data(check);

    let response = schema(Answers::default()).execute(request).await;

    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let role = json!({ "id": ROLE, "name": "Billing" });
    assert_eq!(
        response.data.into_json().unwrap(),
        json!({ "_entities": [role.clone(), role.clone(), role] })
    );
    assert_eq!(refused_actions(&recorded), Vec::<String>::new());
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}
