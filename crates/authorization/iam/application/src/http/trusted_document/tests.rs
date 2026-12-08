use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, Request, StatusCode};
use iam_domain::{ActorRef, DocumentHash};
use serde_json::{Value, json};
use shared_domain::Uuid;
use test_support::bus::{FakeCommandBus, FakeQueryBus};
use tower::ServiceExt as _;

use crate::error::IamError;
use crate::fixtures::{USER, principal, recorded};
use crate::http::{IamState, router};
use crate::trusted_document_fixtures::{
    Answers, Asked, DOCUMENT, HASH, scenario, stored, unavailable,
};

const BODY: &str = r#"{"document":"query Me { me { id } }","clientName":"web-app"}"#;

fn app(answers: Answers) -> (Router, Arc<FakeCommandBus>, Arc<FakeQueryBus>, Asked) {
    let (state, commands, queries, asked) = scenario(answers);
    let (routes, _document) = router::<IamState>().split_for_parts();
    (routes.with_state(state), commands, queries, asked)
}

fn request(method: Method, uri: &str, body: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    let mut request = builder
        .body(Body::from(body.unwrap_or_default().to_owned()))
        .unwrap();
    request.extensions_mut().insert(principal());
    request
}

fn put(hash: &str, body: &str) -> Request<Body> {
    request(
        Method::PUT,
        &format!("/trusted-documents/{hash}"),
        Some(body),
    )
}

async fn answer(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn document_json() -> Value {
    json!({
        "hash": HASH,
        "clientName": "web-app",
        "document": DOCUMENT,
        "createdBy": "system:startup",
        "createdAt": "1970-01-01T00:00:00.000000Z",
    })
}

#[tokio::test]
async fn a_new_document_is_201_with_the_stored_document() {
    let (app, commands, queries, asked) = app(Answers::default());

    let (status, body) = answer(app, put(HASH, BODY)).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body, document_json());
    assert_eq!(commands.dispatched(), ["RegisterTrustedDocumentCommand"]);
    assert_eq!(
        queries.asked(),
        ["GetTrustedDocumentQuery", "GetTrustedDocumentQuery"]
    );
    let sent = recorded(&asked.registrations);
    let [command] = sent.as_slice() else {
        panic!("one registration: {sent:?}");
    };
    assert_eq!(command.actor, ActorRef::User(Uuid::parse(USER).unwrap()));
    assert_eq!(command.hash, HASH);
    assert_eq!(command.client_name, "web-app");
    assert_eq!(command.document, DOCUMENT);
}

#[tokio::test]
async fn a_registered_hash_is_200_with_the_stored_document() {
    let answers = Answers {
        reads: vec![Ok(Some(stored()))],
        ..Answers::default()
    };
    let (app, commands, _queries, _asked) = app(answers);

    let (status, body) = answer(app, put(HASH, BODY)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, document_json());
    assert_eq!(commands.dispatched(), ["RegisterTrustedDocumentCommand"]);
}

#[tokio::test]
async fn an_invalid_hash_reads_nothing_and_answers_the_violation_of_the_command() {
    let answers = Answers {
        register: Err(|| IamError::invalid_property("hash", "bad", "format")),
        ..Answers::default()
    };
    let (app, _commands, queries, _asked) = app(answers);

    let (status, body) = answer(app, put("ABC", BODY)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "hash");
    assert_eq!(queries.asked().len(), 0);
}

#[tokio::test]
async fn an_invalid_hash_that_the_command_let_through_is_still_a_violation() {
    let (app, _commands, _queries, _asked) = app(Answers::default());

    let (status, body) = answer(app, put("ABC", BODY)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "hash");
    assert_eq!(body["violations"][0]["code"], "format");
}

#[tokio::test]
async fn a_document_removed_before_the_read_back_is_404() {
    let answers = Answers {
        reads: vec![Ok(None), Ok(None)],
        ..Answers::default()
    };

    let (status, _body) = answer(app(answers).0, put(HASH, BODY)).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_limit_is_409_problem_json() {
    let answers = Answers {
        register: Err(|| IamError::TrustedDocumentLimit),
        ..Answers::default()
    };

    let (status, body) = answer(app(answers).0, put(HASH, BODY)).await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["type"], "/problems/trusted-document-limit");
}

#[tokio::test]
async fn a_body_with_an_unknown_member_is_refused_before_any_read() {
    let (app, commands, queries, _asked) = app(Answers::default());

    let (status, _body) = answer(
        app,
        put(HASH, r#"{"document":"{ a }","clientName":"web","extra":1}"#),
    )
    .await;

    assert!(status.is_client_error(), "{status}");
    assert_eq!(commands.dispatched().len(), 0);
    assert_eq!(queries.asked().len(), 0);
}

#[tokio::test]
async fn a_storage_failure_of_the_first_read_is_500() {
    let answers = Answers {
        reads: vec![Err(unavailable)],
        ..Answers::default()
    };

    let (status, _body) = answer(app(answers).0, put(HASH, BODY)).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn a_removal_answers_the_hash() {
    let (app, commands, _queries, asked) = app(Answers::default());

    let (status, body) = answer(
        app,
        request(Method::DELETE, &format!("/trusted-documents/{HASH}"), None),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "hash": HASH }));
    assert_eq!(commands.dispatched(), ["RemoveTrustedDocumentCommand"]);
    let sent = recorded(&asked.removals);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].hash, DocumentHash::new(HASH).unwrap());
}

#[tokio::test]
async fn removing_an_unknown_hash_is_404_and_an_invalid_hash_is_422() {
    let unknown = Answers {
        remove: Err(|| IamError::NotFound),
        ..Answers::default()
    };
    let (app_unknown, ..) = app(unknown);
    let (app_invalid, commands, ..) = app(Answers::default());

    let (missing, _body) = answer(
        app_unknown,
        request(Method::DELETE, &format!("/trusted-documents/{HASH}"), None),
    )
    .await;
    let (invalid, body) = answer(
        app_invalid,
        request(Method::DELETE, "/trusted-documents/abc", None),
    )
    .await;

    assert_eq!(missing, StatusCode::NOT_FOUND);
    assert_eq!(invalid, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "hash");
    assert_eq!(commands.dispatched().len(), 0);
}

#[tokio::test]
async fn a_list_answers_the_page_and_its_cursor() {
    let (app, _commands, _queries, asked) = app(Answers::default());

    let (status, body) = answer(
        app,
        request(
            Method::GET,
            &format!("/trusted-documents?limit=5&after={HASH}"),
            None,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "items": [document_json()], "nextCursor": HASH })
    );
    let lists = recorded(&asked.lists);
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0].limit, 5);
    assert_eq!(lists[0].after, Some(DocumentHash::new(HASH).unwrap()));
}

#[tokio::test]
async fn a_list_with_an_invalid_cursor_or_limit_is_422() {
    let (cursor, _body) = answer(
        app(Answers::default()).0,
        request(Method::GET, "/trusted-documents?after=xyz", None),
    )
    .await;
    let (limit, _body) = answer(
        app(Answers::default()).0,
        request(Method::GET, "/trusted-documents?limit=0", None),
    )
    .await;

    assert_eq!(cursor, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(limit, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_storage_failure_of_the_list_is_500() {
    let answers = Answers {
        page: Err(unavailable),
        ..Answers::default()
    };

    let (status, _body) = answer(
        app(answers).0,
        request(Method::GET, "/trusted-documents", None),
    )
    .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}
