//! The composition of the supergraph at the activation and the retirement of GraphQL
//! specifications through the production wiring over PostgreSQL (story 3.6 of issue #27, FR-8,
//! ADR 0034): IAM's own Federation v2 schema, registered as the subgraph `iam`, composes with the
//! stub subgraph; an activation that composes stores the new active supergraph in the policy
//! version of the change; one that does not compose is refused with 422
//! `/problems/supergraph-composition-failed` (`VALIDATION_FAILED` over GraphQL) and changes
//! nothing; a service that is not registered composes nothing. The writes do not wait for the
//! relay, which does not run.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use iam_domain::{AccessTokenVerifier, ServiceName, SubjectRef};
use iam_infrastructure::JwtAccessTokenVerifier;
use serde_json::{Value, json};
use service::bootstrap::{
    Adapters, bootstrap_administrator, register_iam_specs, router, token_repository,
};
use shared_domain::Clock;
use sqlx::PgPool;
use test_support::clock::FixedClock;
use tower::ServiceExt as _;

use crate::authentication::config;
use crate::authentication::test_keys::{NOW, TestKey, service_claims};
use crate::support::database_url;

/// The service principal of [`service_claims`], bootstrapped as the administrator.
const ADMINISTRATOR: &str = "user-service";

/// The stub subgraph of `config/federation/stub-subgraph.graphql`, which composes with IAM.
const STUB_SDL: &str = include_str!("../../../../config/federation/stub-subgraph.graphql");

/// A stub version whose `Role` is keyed by `name`, while IAM keys it by `id`: `KEY_MISMATCH`.
const STUB_KEY_MISMATCH_SDL: &str = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"name\", resolvable: false) {\n  name: String!\n}\n";

/// The active supergraph: its hash, its SDL and its policy version.
const ACTIVE_SUPERGRAPH: &str =
    "SELECT content_hash, sdl, policy_version FROM iam_supergraphs WHERE active";

/// The application over the test database with IAM's own specifications registered and
/// [`ADMINISTRATOR`] as its administrator, and the administrator's token.
async fn app(pool: &PgPool, name: &str) -> (Router, String) {
    let key = TestKey::generate();
    let mut config = config(name, &key);
    config.database.url = database_url(pool).await.into();
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(NOW))
            .unwrap(),
    ));
    let verifier: Arc<dyn AccessTokenVerifier> = Arc::new(
        JwtAccessTokenVerifier::from_file(
            &config.tokens.public_keys_file,
            &config.tokens.jwt,
            Arc::clone(&clock),
        )
        .unwrap(),
    );
    let mut adapters = Adapters::connect(&config).unwrap();
    adapters.tokens = token_repository(&config, verifier, &clock, pool);
    register_iam_specs(&adapters).await.unwrap();
    bootstrap_administrator(
        &adapters,
        SubjectRef::service(ServiceName::new(ADMINISTRATOR).unwrap()),
    )
    .await
    .unwrap();
    adapters.write_unit_of_work = Arc::clone(&adapters.unit_of_work);
    (
        router(adapters, &config).unwrap(),
        key.sign(&service_claims()),
    )
}

struct Reply {
    status: StatusCode,
    content_type: Option<String>,
    policy_version: Option<i64>,
    body: Value,
}

async fn send(app: &Router, (method, path): (Method, &str), token: &str, body: &Value) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    Reply {
        status: parts.status,
        content_type: parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        policy_version: parts
            .headers
            .get("iam-policy-version")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok()),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// Registers `service` as a subgraph, as Story 3.7 will through its API.
async fn register(pool: &PgPool, service: &str) {
    sqlx::query(
        "INSERT INTO iam_subgraphs (service, routing_url, created_at, updated_at) \
         VALUES ($1, $2, now(), now())",
    )
    .bind(service)
    .bind(format!("http://{service}:4000/graphql"))
    .execute(pool)
    .await
    .unwrap();
}

/// Uploads `sdl` as a draft version of `service` and returns its id.
async fn upload(app: &Router, token: &str, service: &str, sdl: &str) -> String {
    let reply = send(
        app,
        (Method::POST, "/api/graphql-specs"),
        token,
        &json!({"service": service, "sdl": sdl}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}

async fn activate(app: &Router, token: &str, id: &str) -> Reply {
    send(
        app,
        (
            Method::POST,
            &format!("/api/graphql-specs/{id}/permissions"),
        ),
        token,
        &json!({}),
    )
    .await
}

async fn active_supergraph(pool: &PgPool) -> Option<(Vec<u8>, String, i64)> {
    sqlx::query_as(ACTIVE_SUPERGRAPH)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn count(pool: &PgPool, statement: &'static str) -> i64 {
    sqlx::query_scalar(statement).fetch_one(pool).await.unwrap()
}

async fn policy_version(pool: &PgPool) -> i64 {
    count(pool, "SELECT version FROM iam_policy_epoch").await
}

/// The stub registered beside IAM, with the composing stub version active.
async fn composed(pool: &PgPool, name: &str) -> (Router, String) {
    register(pool, "iam").await;
    register(pool, "stub").await;
    let (app, token) = app(pool, name).await;
    let id = upload(&app, &token, "stub", STUB_SDL).await;
    let reply = activate(&app, &token, &id).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    (app, token)
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_activation_that_composes_stores_the_supergraph_in_its_policy_version(pool: PgPool) {
    register(&pool, "iam").await;
    register(&pool, "stub").await;
    let (app, token) = app(&pool, "compose-activation").await;
    let id = upload(&app, &token, "stub", STUB_SDL).await;

    let reply = activate(&app, &token, &id).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let (hash, sdl, version) = active_supergraph(&pool).await.unwrap();
    assert_eq!(Some(version), reply.policy_version);
    assert_eq!(version, policy_version(&pool).await);
    assert_eq!(hash.len(), 32);
    assert!(sdl.contains(r#"IAM @join__graph(name: "iam", url: "http://iam:4000/graphql")"#));
    assert!(sdl.contains(r#"STUB @join__graph(name: "stub", url: "http://stub:4000/graphql")"#));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM iam_supergraphs WHERE active").await,
        1
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_activation_that_does_not_compose_is_refused_and_changes_nothing(pool: PgPool) {
    let (app, token) = composed(&pool, "compose-refused").await;
    let before = active_supergraph(&pool).await;
    let version = policy_version(&pool).await;
    let catalogue =
        "SELECT count(*) FROM iam_graphql_permissions WHERE service = 'stub' AND active";
    let entries = count(&pool, catalogue).await;
    let id = upload(&app, &token, "stub", STUB_KEY_MISMATCH_SDL).await;

    let reply = activate(&app, &token, &id).await;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        reply.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(
        reply.body["type"],
        json!("/problems/supergraph-composition-failed")
    );
    let errors = reply.body["errors"].as_array().unwrap();
    assert!(
        errors.contains(&json!({
            "code": "KEY_MISMATCH",
            "coordinate": "Role",
            "subgraphs": ["iam", "stub"],
            "message": "The entity Role has different key field sets in the subgraphs iam, stub.",
        })),
        "{errors:?}"
    );
    assert_eq!(active_supergraph(&pool).await, before);
    assert_eq!(policy_version(&pool).await, version);
    assert_eq!(count(&pool, catalogue).await, entries);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM iam_graphql_specs WHERE service = 'stub' AND status = 'draft'"
        )
        .await,
        1
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_graphql_activation_that_does_not_compose_fails_with_validation_failed(pool: PgPool) {
    let (app, token) = composed(&pool, "compose-graphql").await;
    let before = active_supergraph(&pool).await;
    let id = upload(&app, &token, "stub", STUB_KEY_MISMATCH_SDL).await;

    let reply = send(
        &app,
        (Method::POST, "/api/graphql"),
        &token,
        &json!({
            "query": "mutation($id: ID!) { createGraphqlPermissions(input: {id: $id}) { id } }",
            "variables": {"id": id},
        }),
    )
    .await;

    let error = &reply.body["errors"][0];
    assert_eq!(error["extensions"]["code"], json!("VALIDATION_FAILED"));
    let errors = error["extensions"]["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|item| item["code"] == json!("KEY_MISMATCH")
                && item["coordinate"] == json!("Role")
                && item["subgraphs"] == json!(["iam", "stub"])),
        "{errors:?}"
    );
    assert_eq!(active_supergraph(&pool).await, before);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_retirement_of_a_registered_subgraph_stores_the_supergraph_without_it(pool: PgPool) {
    let (app, token) = composed(&pool, "compose-retirement").await;
    let id: String = sqlx::query_scalar(
        "SELECT id::text FROM iam_graphql_specs WHERE service = 'stub' AND status = 'active'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let reply = send(
        &app,
        (Method::POST, &format!("/api/graphql-specs/{id}/retirement")),
        &token,
        &json!({}),
    )
    .await;

    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let (_hash, sdl, version) = active_supergraph(&pool).await.unwrap();
    assert_eq!(Some(version), reply.policy_version);
    assert!(sdl.contains("IAM @join__graph"));
    assert!(!sdl.contains("STUB @join__graph"));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_activation_of_a_service_that_is_not_registered_composes_nothing(pool: PgPool) {
    let (app, token) = app(&pool, "compose-unregistered").await;
    register(&pool, "iam").await;
    let id = upload(&app, &token, "stub", STUB_KEY_MISMATCH_SDL).await;

    let reply = activate(&app, &token, &id).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(active_supergraph(&pool).await, None);
}
