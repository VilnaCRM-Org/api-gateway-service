use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, Request, StatusCode};
use iam_domain::{ActorRef, ServiceName, SubgraphBinding, SubgraphPath, UpstreamId};
use serde_json::{Value, json};
use shared_domain::Uuid;
use test_support::bus::{FakeCommandBus, FakeQueryBus};
use tower::ServiceExt as _;

use crate::error::IamError;
use crate::fixtures::{Refusal, USER, principal, recorded};
use crate::http::{IamState, router};
use crate::subgraph_fixtures::{
    Answers, Asked, ROUTING_URL, SERVICE, composition_failed, scenario, stored, unavailable,
};

const BODY: &str = r#"{"routingUrl":"http://federation-stub:4001/graphql"}"#;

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

fn put(service: &str, body: &str) -> Request<Body> {
    request(Method::PUT, &format!("/subgraphs/{service}"), Some(body))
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

fn registration_json() -> Value {
    json!({
        "service": SERVICE,
        "routingUrl": ROUTING_URL,
        "upstreamId": null,
        "path": null,
        "createdAt": "1970-01-01T00:00:00.000000Z",
        "updatedAt": "1970-01-01T00:00:00.000000Z",
    })
}

fn stub() -> ServiceName {
    ServiceName::new(SERVICE).unwrap()
}

#[tokio::test]
async fn a_registration_is_200_with_the_stored_registration() {
    let (app, commands, queries, asked) = app(Answers::default());

    let (status, body) = answer(app, put(SERVICE, BODY)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, registration_json());
    assert_eq!(commands.dispatched(), ["RegisterSubgraphCommand"]);
    assert_eq!(queries.asked(), ["GetSubgraphQuery"]);
    let sent = recorded(&asked.registrations);
    let [command] = sent.as_slice() else {
        panic!("one registration: {sent:?}");
    };
    assert_eq!(command.actor, ActorRef::User(Uuid::parse(USER).unwrap()));
    assert_eq!(command.service, stub());
    assert_eq!(command.routing_url, ROUTING_URL);
    assert_eq!((command.upstream_id, command.path.clone()), (None, None));
    assert_eq!(recorded(&asked.reads)[0].service, stub());
}

const UPSTREAM: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

#[tokio::test]
async fn a_bound_registration_sends_the_upstream_and_the_path_and_answers_them() {
    let mut bound = stored();
    bound.binding = Some(SubgraphBinding {
        upstream_id: UpstreamId::parse(UPSTREAM).unwrap(),
        path: SubgraphPath::new("/api/graphql").unwrap(),
    });
    let answers = Answers {
        read: Ok(Some(bound)),
        ..Answers::default()
    };
    let (app, _commands, _queries, asked) = app(answers);
    let body = format!(
        r#"{{"routingUrl":"{ROUTING_URL}","upstreamId":"{UPSTREAM}","path":"/api/graphql"}}"#
    );

    let (status, body) = answer(app, put(SERVICE, &body)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["upstreamId"], UPSTREAM);
    assert_eq!(body["path"], "/api/graphql");
    let sent = recorded(&asked.registrations);
    assert_eq!(
        sent[0].upstream_id,
        Some(UpstreamId::parse(UPSTREAM).unwrap())
    );
    assert_eq!(sent[0].path.as_deref(), Some("/api/graphql"));
}

#[tokio::test]
async fn an_upstream_id_that_is_not_a_uuid_is_422_and_sends_no_command() {
    let (app, commands, _queries, _asked) = app(Answers::default());
    let body = format!(r#"{{"routingUrl":"{ROUTING_URL}","upstreamId":"core"}}"#);

    let (status, body) = answer(app, put(SERVICE, &body)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "upstreamId");
    assert_eq!(body["violations"][0]["code"], "uuid");
    assert_eq!(commands.dispatched().len(), 0);
}

#[tokio::test]
async fn an_unknown_upstream_or_a_relative_path_is_the_422_of_the_command() {
    let refusals: [(&str, Refusal); 2] = [
        ("upstreamId", || {
            IamError::invalid_property("upstreamId", "unknown", "exists")
        }),
        ("path", || {
            IamError::invalid_property("path", "relative", "format")
        }),
    ];
    for (property, refusal) in refusals {
        let answers = Answers {
            register: Err(refusal),
            ..Answers::default()
        };
        let (app, _commands, queries, _asked) = app(answers);
        let body = format!(r#"{{"routingUrl":"{ROUTING_URL}","upstreamId":"{UPSTREAM}"}}"#);

        let (status, body) = answer(app, put(SERVICE, &body)).await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["violations"][0]["propertyPath"], property);
        assert_eq!(queries.asked().len(), 0);
    }
}

#[tokio::test]
async fn an_invalid_service_is_422_and_sends_no_command() {
    let (app, commands, queries, _asked) = app(Answers::default());

    let (status, body) = answer(app, put("Stub", BODY)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "service");
    assert_eq!(body["violations"][0]["code"], "pattern");
    assert_eq!(commands.dispatched().len(), 0);
    assert_eq!(queries.asked().len(), 0);
}

#[tokio::test]
async fn a_refused_routing_url_is_the_violation_of_the_command() {
    let answers = Answers {
        register: Err(|| IamError::invalid_property("routingUrl", "bad", "format")),
        ..Answers::default()
    };
    let (app, _commands, queries, _asked) = app(answers);

    let (status, body) = answer(app, put(SERVICE, r#"{"routingUrl":"ftp://x"}"#)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "routingUrl");
    assert_eq!(queries.asked().len(), 0);
}

#[tokio::test]
async fn a_registration_that_does_not_compose_is_422_with_the_broken_rules() {
    let answers = Answers {
        register: Err(composition_failed),
        ..Answers::default()
    };

    let (status, body) = answer(app(answers).0, put(SERVICE, BODY)).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["type"], "/problems/supergraph-composition-failed");
    assert_eq!(body["errors"][0]["code"], "KEY_MISMATCH");
    assert_eq!(body["errors"][0]["subgraphs"], json!(["iam", "stub"]));
}

#[tokio::test]
async fn a_routing_url_change_without_the_credentials_key_is_403_and_a_raced_one_409() {
    let refusals: [(Refusal, StatusCode); 2] = [
        (|| IamError::PermissionDenied, StatusCode::FORBIDDEN),
        (|| IamError::Conflict, StatusCode::CONFLICT),
    ];
    for (refusal, expected) in refusals {
        let answers = Answers {
            register: Err(refusal),
            ..Answers::default()
        };
        let (app, _commands, queries, _asked) = app(answers);

        let (status, body) = answer(app, put(SERVICE, BODY)).await;

        assert_eq!(status, expected);
        assert_eq!(body["status"], expected.as_u16());
        assert_eq!(queries.asked().len(), 0);
    }
}

#[tokio::test]
async fn a_registration_removed_before_the_read_back_is_404() {
    let answers = Answers {
        read: Ok(None),
        ..Answers::default()
    };

    let (status, _body) = answer(app(answers).0, put(SERVICE, BODY)).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_body_with_an_unknown_member_is_refused_before_any_command() {
    let (app, commands, queries, _asked) = app(Answers::default());

    let (status, _body) = answer(
        app,
        put(SERVICE, r#"{"routingUrl":"http://a:1/graphql","extra":1}"#),
    )
    .await;

    assert!(status.is_client_error(), "{status}");
    assert_eq!(commands.dispatched().len(), 0);
    assert_eq!(queries.asked().len(), 0);
}

#[tokio::test]
async fn a_storage_failure_of_the_read_back_is_500() {
    let answers = Answers {
        read: Err(unavailable),
        ..Answers::default()
    };

    let (status, _body) = answer(app(answers).0, put(SERVICE, BODY)).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn a_removal_answers_the_service() {
    let (app, commands, _queries, asked) = app(Answers::default());

    let (status, body) = answer(
        app,
        request(Method::DELETE, &format!("/subgraphs/{SERVICE}"), None),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "service": SERVICE }));
    assert_eq!(commands.dispatched(), ["RemoveSubgraphCommand"]);
    let sent = recorded(&asked.removals);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].service, stub());
    assert_eq!(sent[0].actor, ActorRef::User(Uuid::parse(USER).unwrap()));
}

#[tokio::test]
async fn removing_an_unknown_service_is_404_and_an_invalid_one_is_422() {
    let unknown = Answers {
        remove: Err(|| IamError::NotFound),
        ..Answers::default()
    };
    let refused = Answers {
        remove: Err(composition_failed),
        ..Answers::default()
    };
    let (app_unknown, ..) = app(unknown);
    let (app_refused, ..) = app(refused);
    let (app_invalid, commands, ..) = app(Answers::default());

    let (missing, _body) = answer(
        app_unknown,
        request(Method::DELETE, &format!("/subgraphs/{SERVICE}"), None),
    )
    .await;
    let (composition, refusal) = answer(
        app_refused,
        request(Method::DELETE, &format!("/subgraphs/{SERVICE}"), None),
    )
    .await;
    let (invalid, body) = answer(
        app_invalid,
        request(Method::DELETE, "/subgraphs/-stub", None),
    )
    .await;

    assert_eq!(missing, StatusCode::NOT_FOUND);
    assert_eq!(composition, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refusal["type"], "/problems/supergraph-composition-failed");
    assert_eq!(invalid, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "service");
    assert_eq!(commands.dispatched().len(), 0);
}

#[tokio::test]
async fn a_list_answers_the_page_and_its_cursor() {
    let (app, _commands, _queries, asked) = app(Answers::default());

    let (status, body) = answer(
        app,
        request(Method::GET, "/subgraphs?limit=5&after=billing", None),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "items": [registration_json()], "nextCursor": SERVICE })
    );
    let lists = recorded(&asked.lists);
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0].limit, 5);
    assert_eq!(lists[0].after, Some(ServiceName::new("billing").unwrap()));
}

#[tokio::test]
async fn a_list_with_an_invalid_cursor_or_limit_is_422() {
    let (cursor, body) = answer(
        app(Answers::default()).0,
        request(Method::GET, "/subgraphs?after=Billing", None),
    )
    .await;
    let (limit, _body) = answer(
        app(Answers::default()).0,
        request(Method::GET, "/subgraphs?limit=0", None),
    )
    .await;

    assert_eq!(cursor, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["violations"][0]["propertyPath"], "after");
    assert_eq!(limit, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_storage_failure_of_the_list_is_500() {
    let answers = Answers {
        page: Err(unavailable),
        ..Answers::default()
    };

    let (status, _body) = answer(app(answers).0, request(Method::GET, "/subgraphs", None)).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}
