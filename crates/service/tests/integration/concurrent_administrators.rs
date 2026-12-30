//! Administrators writing side by side through the production wiring over PostgreSQL (FR-24,
//! FR-25, FR-5): the grant replacements of two administrators sent at once all commit, because a
//! guard verdict is refused only when the actor's own rights changed meanwhile, and two
//! administrators revoking each other at once still leave one administrator: the one that comes
//! second has lost its rights and is refused. The writes do not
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
use crate::authentication::test_keys::{NOW, TestKey, USER_ID, service_claims, user_claims};
use crate::support::database_url;

/// The service principal of [`service_claims`], bootstrapped as the first administrator.
const FIRST: &str = "user-service";
/// How many roles each administrator changes at once.
const ROLES_EACH: usize = 6;
/// The active global assignments of the platform administrator role.
const ADMINISTRATORS: &str = "SELECT count(*) FROM iam_user_roles u JOIN iam_roles r ON r.id = u.role_id \
     WHERE r.name = 'iam-platform-admin' AND u.revoked_at IS NULL";

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

/// The application over the test database with [`FIRST`] as its administrator; its writes commit
/// without waiting for the relay.
async fn app(pool: &PgPool, name: &str, key: &TestKey) -> Router {
    let mut config = config(name, key);
    config.database.url = database_url(pool).await.into();
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(at(NOW)));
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
        SubjectRef::service(ServiceName::new(FIRST).unwrap()),
    )
    .await
    .unwrap();
    adapters.write_unit_of_work = Arc::clone(&adapters.unit_of_work);
    router(adapters, &config).unwrap()
}

struct Reply {
    status: StatusCode,
    etag: Option<String>,
    body: Value,
}

async fn send(
    app: &Router,
    (method, path): (Method, &str),
    token: &str,
    if_match: Option<&str>,
    body: Option<Value>,
) -> Reply {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(etag) = if_match {
        request = request.header(header::IF_MATCH, etag);
    }
    let body = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    Reply {
        status: parts.status,
        etag: parts
            .headers
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn scalar(pool: &PgPool, statement: &'static str) -> String {
    sqlx::query_scalar(statement).fetch_one(pool).await.unwrap()
}

async fn count(pool: &PgPool, statement: &'static str) -> i64 {
    sqlx::query_scalar(statement).fetch_one(pool).await.unwrap()
}

/// Makes the user of [`user_claims`] the second administrator, assigned by the first; returns
/// the tokens of the first and of the second.
async fn two_administrators(app: &Router, pool: &PgPool, key: &TestKey) -> (String, String) {
    let first = key.sign(&service_claims());
    let second = key.sign(&user_claims());
    let admin_role = scalar(
        pool,
        "SELECT id::text FROM iam_roles WHERE name = 'iam-platform-admin'",
    )
    .await;
    let assigned = send(
        app,
        (Method::POST, "/api/user-roles"),
        &first,
        None,
        Some(json!({
            "subject": {"kind": "user", "id": USER_ID},
            "roleId": admin_role,
            "scope": {"kind": "global"},
        })),
    )
    .await;
    assert_eq!(assigned.status, StatusCode::CREATED, "{:?}", assigned.body);
    (first, second)
}

/// Creates a role without grants and returns its id and `ETag`.
async fn create_role(app: &Router, token: &str, name: &str) -> (String, String) {
    let created = send(
        app,
        (Method::POST, "/api/roles"),
        token,
        None,
        Some(json!({"name": name})),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    (
        created.body["id"].as_str().unwrap().to_owned(),
        created.etag.unwrap(),
    )
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn grant_replacements_of_two_administrators_sent_at_once_all_commit(pool: PgPool) {
    let key = TestKey::generate();
    let app = app(&pool, "concurrent-administrators-writes", &key).await;
    let (first, second) = two_administrators(&app, &pool, &key).await;
    let granted = scalar(
        &pool,
        "SELECT permission_key FROM iam_rest_permissions WHERE service = 'iam' ORDER BY permission_key LIMIT 1",
    )
    .await;
    let mut targets = Vec::new();
    for index in 0..ROLES_EACH {
        targets.push((
            first.clone(),
            create_role(&app, &first, &format!("First {index}")).await,
        ));
        targets.push((
            second.clone(),
            create_role(&app, &second, &format!("Second {index}")).await,
        ));
    }

    let mut tasks = Vec::new();
    for (token, (id, etag)) in targets {
        let (app, body) = (app.clone(), json!({"keys": [granted.clone()]}));
        tasks.push(tokio::spawn(async move {
            let path = format!("/api/roles/{id}/permissions");
            send(&app, (Method::PUT, &path), &token, Some(&etag), Some(body))
                .await
                .status
        }));
    }
    let mut statuses = Vec::new();
    for task in tasks {
        statuses.push(task.await.unwrap());
    }

    assert!(
        statuses.iter().all(StatusCode::is_success),
        "every replacement commits: {statuses:?}"
    );
    let granted_roles = count(
        &pool,
        "SELECT count(DISTINCT role_id) FROM iam_role_permissions p JOIN iam_roles r ON r.id = p.role_id \
         WHERE r.name LIKE 'First %' OR r.name LIKE 'Second %'",
    )
    .await;
    assert_eq!(granted_roles, i64::try_from(2 * ROLES_EACH).unwrap());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn two_administrators_revoking_each_other_at_once_leave_one_administrator(pool: PgPool) {
    let key = TestKey::generate();
    let app = app(&pool, "concurrent-administrators-revocations", &key).await;
    let (first, second) = two_administrators(&app, &pool, &key).await;
    let first_assignment = scalar(
        &pool,
        "SELECT id::text FROM iam_user_roles WHERE subject_kind = 'service' AND revoked_at IS NULL",
    )
    .await;
    let second_assignment = scalar(
        &pool,
        "SELECT id::text FROM iam_user_roles WHERE subject_kind = 'user' AND revoked_at IS NULL",
    )
    .await;
    let mut tasks = Vec::new();
    for (token, assignment) in [(first, second_assignment), (second, first_assignment)] {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            let path = format!("/api/user-roles/{assignment}");
            let read = send(&app, (Method::GET, &path), &token, None, None).await;
            send(
                &app,
                (Method::DELETE, &path),
                &token,
                read.etag.as_deref(),
                None,
            )
            .await
            .status
        }));
    }
    let mut statuses = Vec::new();
    for task in tasks {
        statuses.push(task.await.unwrap());
    }

    // The one that comes second has lost its own administrator assignment: depending on where
    // the first commit lands it is refused by the access check of the request (403), by the basis
    // of its guard verdict (409) or by the safeguard of the last administrator (409).
    let revoked = statuses.iter().filter(|status| status.is_success()).count();
    let refused = statuses
        .iter()
        .filter(|status| [StatusCode::CONFLICT, StatusCode::FORBIDDEN].contains(status))
        .count();
    assert_eq!((revoked, refused), (1, 1), "{statuses:?}");
    assert_eq!(count(&pool, ADMINISTRATORS).await, 1);
}
