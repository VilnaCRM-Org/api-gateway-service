//! Request validation of the IAM management API through the production wiring over PostgreSQL
//! (story 4.1 of issue #23): a malformed path identifier is the 400 problem that the `OpenAPI`
//! contract documents, exactly like the template resource; a CORS policy accepts only exact
//! `https` origins (FR-57, FR-89); a route without a body limit takes 64 KiB when it serves
//! GraphQL and 1 MiB otherwise (FR-60); and an upstream in IAM's own seeded namespace is refused
//! (FR-56). A route stored with a plain `http` origin before that rule is still read, and an update
//! or a re-applied route configuration keeps it while the CORS policy is unchanged; a new or
//! changed origin needs `https`. A federated route needs `graphql` and the reserved service
//! `federation`, under which no specification is uploaded (FR-16, ADR 0034). The writes do not
//! wait for the relay, which does not run.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use iam_domain::{AccessTokenVerifier, ServiceName, SubjectRef};
use iam_infrastructure::JwtAccessTokenVerifier;
use serde_json::{Value, json};
use service::bootstrap::{Adapters, bootstrap_administrator, router, token_repository};
use shared_domain::Clock;
use sqlx::PgPool;
use test_support::clock::FixedClock;
use tower::ServiceExt as _;

use crate::authentication::config;
use crate::authentication::test_keys::{NOW, TestKey, service_claims};
use crate::support::database_url;

/// The service principal of [`service_claims`], bootstrapped as the administrator.
const ADMINISTRATOR: &str = "user-service";

/// The application over the test database with [`ADMINISTRATOR`] as its administrator, and the
/// administrator's token.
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
    body: Value,
}

async fn send(app: &Router, method: Method, path: &str, token: &str, body: Option<Value>) -> Reply {
    send_at(app, (method, path), token, "\"1\"", body).await
}

/// Sends the request with `if_match` as the version the caller read.
async fn send_at(
    app: &Router,
    (method, path): (Method, &str),
    token: &str,
    if_match: &str,
    body: Option<Value>,
) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, if_match)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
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
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// Creates the upstream `core` of the catalogue service `core` and returns its id.
async fn upstream(app: &Router, token: &str) -> String {
    upstream_of(app, token, "core").await
}

/// Creates the upstream `name` of the catalogue service `name` and returns its id.
async fn upstream_of(app: &Router, token: &str, name: &str) -> String {
    let created = send(
        app,
        Method::POST,
        "/api/upstreams",
        token,
        Some(json!({
            "name": name,
            "namespace": "platform",
            "service": format!("{name}-service"),
            "catalogService": name,
            "port": 8080,
            "protocol": "h2c",
        })),
    )
    .await;
    assert!(created.status.is_success(), "{:?}", created.body);
    created.body["id"].as_str().unwrap().to_owned()
}

fn route(upstream: &str, path: &str, extra: &Value) -> Value {
    let mut body = json!({
        "host": "app.example.test",
        "methods": ["POST"],
        "pathPattern": path,
        "service": "core",
        "upstreamId": upstream,
    });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    body
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_malformed_path_identifier_is_the_400_problem_of_the_template(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-identifier").await;
    let template = send(
        &app,
        Method::GET,
        "/api/example_api_resources/not-a-uuid",
        &token,
        None,
    )
    .await;

    for (method, path) in [
        (Method::GET, "/api/roles/not-a-uuid"),
        (Method::DELETE, "/api/roles/not-a-uuid"),
        (Method::GET, "/api/upstreams/xyz"),
        (Method::GET, "/api/routes/zzz"),
        (Method::DELETE, "/api/routes/zzz"),
        (Method::GET, "/api/bulk-operations/xyz"),
        (Method::GET, "/api/users/xyz/role-permissions"),
        (Method::GET, "/api/session-revocations/xyz"),
    ] {
        let reply = send(&app, method.clone(), path, &token, None).await;

        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{method} {path}");
        assert_eq!(reply.status, template.status, "{method} {path}");
        assert_eq!(reply.content_type, template.content_type, "{method} {path}");
        assert_eq!(reply.body["type"], template.body["type"], "{method} {path}");
        assert_eq!(reply.body["title"], json!("Bad Request"), "{method} {path}");
    }
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_cors_policy_takes_only_exact_https_origins(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-cors").await;
    let upstream = upstream(&app, &token).await;

    let insecure = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(
            &upstream,
            "/insecure",
            &json!({"cors": {"origins": ["http://insecure.test"]}}),
        )),
    )
    .await;
    let secure = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(
            &upstream,
            "/secure",
            &json!({"cors": {"origins": ["https://app.example.test"]}}),
        )),
    )
    .await;

    assert_eq!(insecure.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        insecure.body["violations"][0]["propertyPath"],
        json!("cors.origins")
    );
    assert!(secure.status.is_success(), "{:?}", secure.body);
    assert_eq!(
        secure.body["cors"]["origins"],
        json!(["https://app.example.test"])
    );
}

/// Creates a route on `/legacy` with an `https` origin and rewrites the stored origin to the
/// plain `http` origin that a route written before FR-57 and FR-89 required `https` may hold;
/// returns the route's id.
async fn legacy_route(app: &Router, pool: &PgPool, token: &str) -> String {
    let upstream = upstream(app, token).await;
    let created = send(
        app,
        Method::POST,
        "/api/routes",
        token,
        Some(route(
            &upstream,
            "/legacy",
            &json!({"cors": {"origins": ["https://legacy.example.test"]}}),
        )),
    )
    .await;
    assert!(created.status.is_success(), "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    sqlx::query(
        "UPDATE iam_routes
        SET cors = replace(cors::text, 'https://legacy', 'http://legacy')::jsonb
        WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(pool)
    .await
    .unwrap();
    id
}

fn assert_refused_origin(reply: &Reply, property_path: &str) {
    assert_eq!(
        reply.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        reply.body
    );
    assert_eq!(
        reply.body["violations"][0]["propertyPath"],
        json!(property_path)
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_route_stored_with_a_plain_http_origin_is_still_read_and_kept_until_its_cors_changes(
    pool: PgPool,
) {
    let (app, token) = app(&pool, "iam-request-validation-legacy-cors").await;
    let id = legacy_route(&app, &pool, &token).await;
    let path = format!("/api/routes/{id}");

    let read = send(&app, Method::GET, &path, &token, None).await;
    let keeps_http = send(
        &app,
        Method::PATCH,
        &path,
        &token,
        Some(json!({"methods": ["GET", "POST"]})),
    )
    .await;
    let sets_http = send_at(
        &app,
        (Method::PATCH, &path),
        &token,
        "\"2\"",
        Some(json!({"cors": {"origins": ["http://insecure.test"]}})),
    )
    .await;
    let adds_http = send_at(
        &app,
        (Method::PATCH, &path),
        &token,
        "\"2\"",
        Some(json!({"cors": {"origins": [
            "http://legacy.example.test",
            "http://insecure.test",
        ]}})),
    )
    .await;
    let sets_https = send_at(
        &app,
        (Method::PATCH, &path),
        &token,
        "\"2\"",
        Some(json!({"cors": {"origins": ["https://legacy.example.test"]}})),
    )
    .await;

    assert_eq!(read.status, StatusCode::OK, "{:?}", read.body);
    assert_eq!(
        read.body["cors"]["origins"],
        json!(["http://legacy.example.test"])
    );
    assert_eq!(keeps_http.status, StatusCode::OK, "{:?}", keeps_http.body);
    assert_eq!(keeps_http.body["methods"], json!(["GET", "POST"]));
    assert_eq!(
        keeps_http.body["cors"]["origins"],
        json!(["http://legacy.example.test"])
    );
    assert_refused_origin(&sets_http, "cors.origins");
    assert_refused_origin(&adds_http, "cors.origins");
    assert_eq!(sets_https.status, StatusCode::OK, "{:?}", sets_https.body);
    assert_eq!(
        sets_https.body["cors"]["origins"],
        json!(["https://legacy.example.test"])
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_route_configuration_reapplied_with_a_stored_plain_http_origin_keeps_it(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-legacy-configuration").await;
    legacy_route(&app, &pool, &token).await;
    let path = "/api/route-configurations/app.example.test";
    let read = send(&app, Method::GET, path, &token, None).await;
    assert_eq!(read.status, StatusCode::OK, "{:?}", read.body);
    let version = format!("\"{}\"", read.body["version"]);
    let unchanged = json!({"routes": read.body["routes"].clone()});
    let mut changed = unchanged.clone();
    changed["routes"][0]["cors"]["origins"] = json!(["http://insecure.test"]);
    let mut slower = unchanged.clone();
    slower["routes"][0]["requestTimeoutMs"] = json!(5_000);

    let changes_http = send_at(&app, (Method::PUT, path), &token, &version, Some(changed)).await;
    let reapplied = send_at(&app, (Method::PUT, path), &token, &version, Some(unchanged)).await;
    let keeps_http = send_at(&app, (Method::PUT, path), &token, &version, Some(slower)).await;
    let after = send(&app, Method::GET, path, &token, None).await;

    assert_refused_origin(&changes_http, "routes[0].cors.origins");
    assert!(reapplied.status.is_success(), "{:?}", reapplied.body);
    assert!(keeps_http.status.is_success(), "{:?}", keeps_http.body);
    assert_eq!(
        after.body["routes"][0]["cors"]["origins"],
        json!(["http://legacy.example.test"])
    );
    assert_eq!(after.body["routes"][0]["requestTimeoutMs"], json!(5_000));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_route_without_a_body_limit_takes_the_default_of_its_kind(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-body-limit").await;
    let upstream = upstream(&app, &token).await;

    let graphql = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(&upstream, "/graphql", &json!({"graphql": true}))),
    )
    .await;
    let rest = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(&upstream, "/api/orders", &json!({}))),
    )
    .await;
    let over_graphql = send(
        &app,
        Method::POST,
        "/api/graphql",
        &token,
        Some(json!({
            "query": format!(
                "mutation {{ createRoute(input: {{host: \"app.example.test\", methods: [\"POST\"], \
                 pathPattern: \"/other/graphql\", service: \"core\", upstreamId: \"{upstream}\", \
                 graphql: true}}) {{ bodyLimitBytes }} }}"
            ),
        })),
    )
    .await;

    assert!(graphql.status.is_success(), "{:?}", graphql.body);
    assert_eq!(graphql.body["bodyLimitBytes"], json!(65_536));
    assert!(rest.status.is_success(), "{:?}", rest.body);
    assert_eq!(rest.body["bodyLimitBytes"], json!(1_048_576));
    assert_eq!(
        over_graphql.body["data"]["createRoute"]["bodyLimitBytes"],
        json!(65_536),
        "{:?}",
        over_graphql.body
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_upstream_in_the_seeded_iam_namespace_is_refused(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-namespace").await;

    let refused = send(
        &app,
        Method::POST,
        "/api/upstreams",
        &token,
        Some(json!({
            "name": "into-iam",
            "namespace": "iam",
            "service": "s",
            "catalogService": "core",
            "port": 8080,
            "protocol": "http1",
        })),
    )
    .await;

    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.body["violations"][0]["propertyPath"],
        json!("namespace")
    );
    assert_eq!(refused.body["violations"][0]["code"], json!("reserved"));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_federated_route_needs_graphql_and_the_service_federation(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-federated-refused").await;
    let core = upstream(&app, &token).await;
    let router = upstream_of(&app, &token, "federation").await;
    let federation = json!({"service": "federation", "federated": true});

    let without_graphql = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(&router, "/graphql", &federation)),
    )
    .await;
    let of_core = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(
            &core,
            "/graphql",
            &json!({"graphql": true, "federated": true}),
        )),
    )
    .await;
    let over_graphql = send(
        &app,
        Method::POST,
        "/api/graphql",
        &token,
        Some(json!({
            "query": format!(
                "mutation {{ createRoute(input: {{host: \"app.example.test\", methods: [\"POST\"], \
                 pathPattern: \"/graphql\", service: \"core\", upstreamId: \"{core}\", \
                 graphql: true, federated: true}}) {{ federated }} }}"
            ),
        })),
    )
    .await;

    assert_refused_origin(&without_graphql, "federated");
    assert_eq!(
        without_graphql.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_refused_origin(&of_core, "service");
    assert_eq!(
        over_graphql.body["errors"][0]["extensions"]["code"],
        json!("VALIDATION_FAILED"),
        "{:?}",
        over_graphql.body
    );
}

/// The newest payload of the state record `route/<id>` in the outbox.
async fn route_state(pool: &PgPool, id: &str) -> Value {
    let payload: String = sqlx::query_scalar(
        "SELECT payload FROM iam_outbox WHERE kind = 'state' AND record_key = $1
        ORDER BY position DESC LIMIT 1",
    )
    .bind(format!("route/{id}"))
    .fetch_one(pool)
    .await
    .unwrap();
    serde_json::from_str(&payload).unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_federated_route_reads_back_federated_over_rest_and_graphql_and_in_its_state_record(
    pool: PgPool,
) {
    let (app, token) = app(&pool, "iam-request-validation-federated").await;
    let router = upstream_of(&app, &token, "federation").await;

    let created = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(
            &router,
            "/graphql",
            &json!({"service": "federation", "graphql": true, "federated": true}),
        )),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let read = send(
        &app,
        Method::GET,
        &format!("/api/routes/{id}"),
        &token,
        None,
    )
    .await;
    let over_graphql = send(
        &app,
        Method::POST,
        "/api/graphql",
        &token,
        Some(json!({
            "query": format!("{{ route(id: \"{id}\") {{ id graphql federated service }} }}"),
        })),
    )
    .await;
    let configuration = send(
        &app,
        Method::GET,
        "/api/route-configurations/app.example.test",
        &token,
        None,
    )
    .await;

    assert_eq!(created.body["federated"], json!(true));
    assert_eq!(read.body["federated"], json!(true), "{:?}", read.body);
    assert_eq!(read.body["graphql"], json!(true));
    assert_eq!(
        over_graphql.body["data"]["route"],
        json!({"id": id, "graphql": true, "federated": true, "service": "federation"}),
        "{:?}",
        over_graphql.body
    );
    assert_eq!(
        configuration.body["routes"][0]["federated"],
        json!(true),
        "{:?}",
        configuration.body
    );
    assert_eq!(
        route_state(&pool, &id).await["flags"]["federated"],
        json!(true)
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_route_that_is_not_federated_cannot_accept_only_trusted_documents(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-trusted-refused").await;
    let router = upstream_of(&app, &token, "federation").await;

    let refused = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(
            &router,
            "/graphql",
            &json!({"service": "federation", "graphql": true, "federated": false,
                "trustedDocumentsOnly": true}),
        )),
    )
    .await;
    let over_graphql = send(
        &app,
        Method::POST,
        "/api/graphql",
        &token,
        Some(json!({
            "query": format!(
                "mutation {{ createRoute(input: {{host: \"app.example.test\", methods: [\"POST\"], \
                 pathPattern: \"/graphql\", service: \"federation\", upstreamId: \"{router}\", \
                 graphql: true, trustedDocumentsOnly: true}}) {{ trustedDocumentsOnly }} }}"
            ),
        })),
    )
    .await;

    assert_refused_origin(&refused, "trustedDocumentsOnly");
    assert_eq!(
        refused.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(
        refused.body["violations"][0]["code"],
        json!("federated_required")
    );
    assert_eq!(
        over_graphql.body["errors"][0]["extensions"]["code"],
        json!("VALIDATION_FAILED"),
        "{:?}",
        over_graphql.body
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_trusted_documents_only_route_reads_back_over_rest_and_graphql_and_in_its_state_record(
    pool: PgPool,
) {
    let (app, token) = app(&pool, "iam-request-validation-trusted").await;
    let router = upstream_of(&app, &token, "federation").await;

    let created = send(
        &app,
        Method::POST,
        "/api/routes",
        &token,
        Some(route(
            &router,
            "/graphql",
            &json!({"service": "federation", "graphql": true, "federated": true,
                "trustedDocumentsOnly": true}),
        )),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let read = send(
        &app,
        Method::GET,
        &format!("/api/routes/{id}"),
        &token,
        None,
    )
    .await;
    let over_graphql = send(
        &app,
        Method::POST,
        "/api/graphql",
        &token,
        Some(json!({
            "query": format!(
                "{{ route(id: \"{id}\") {{ id federated trustedDocumentsOnly }} }}"
            ),
        })),
    )
    .await;

    assert_eq!(created.body["trustedDocumentsOnly"], json!(true));
    assert_eq!(
        read.body["trustedDocumentsOnly"],
        json!(true),
        "{:?}",
        read.body
    );
    assert_eq!(
        over_graphql.body["data"]["route"],
        json!({"id": id, "federated": true, "trustedDocumentsOnly": true}),
        "{:?}",
        over_graphql.body
    );
    let state = route_state(&pool, &id).await;
    assert_eq!(state["flags"]["trustedDocumentsOnly"], json!(true));
    assert_eq!(state["flags"]["federated"], json!(true));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_specification_of_the_reserved_service_federation_is_refused(pool: PgPool) {
    let (app, token) = app(&pool, "iam-request-validation-federation-specs").await;

    let openapi = send(
        &app,
        Method::POST,
        "/api/openapi-specs",
        &token,
        Some(json!({"service": "federation", "document": "{}"})),
    )
    .await;
    let graphql = send(
        &app,
        Method::POST,
        "/api/graphql-specs",
        &token,
        Some(json!({"service": "federation", "sdl": "type Query { a: Int }"})),
    )
    .await;

    assert_eq!(openapi.status, StatusCode::FORBIDDEN, "{:?}", openapi.body);
    assert_eq!(graphql.status, StatusCode::FORBIDDEN, "{:?}", graphql.body);
    assert_eq!(openapi.body["status"], json!(403));
    assert_eq!(graphql.body["status"], json!(403));
}
