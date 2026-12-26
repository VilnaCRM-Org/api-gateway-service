//! The route Job of a service against the management API (Story 16.7, ADR 0036): a projected
//! `ServiceAccount` token, reviewed by a stub of the Kubernetes API, applies the route set of its
//! own service and nothing else, over the production wiring and PostgreSQL.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::post;
use http_body_util::BodyExt as _;
use iam_domain::{
    AccessTokenVerifier, AutomationRole, ServiceAccountBinding, ServiceAccountTrust, ServiceName,
    SubjectRef,
};
use iam_infrastructure::{
    JwtAccessTokenVerifier, KubernetesSettings, KubernetesTokenReviewer, PgRevocationView,
};
use serde_json::{Value, json};
use service::bootstrap::{
    Adapters, Bootstrapped, PrincipalSeed, ServiceAccountAdapters, bootstrap_administrator, router,
    seed_principals, token_repository,
};
use shared_domain::Clock;
use sqlx::PgPool;
use test_support::clock::FixedClock;
use tower::ServiceExt as _;

use crate::authentication::config;
use crate::authentication::test_keys::{NOW, TestKey};
use crate::support::database_url;

const HOST: &str = "/api/route-configurations/users.example.test";
const USERS: &str = "system:serviceaccount:users:route-register";
const DRILL: &str = "system:serviceaccount:iam:policy-drill";

/// What the stub of the Kubernetes API answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cluster {
    /// It accepts every token as the account that the token names.
    Accepting,
    /// It accepts none.
    Refusing,
    /// It answers 500.
    Failing,
}

#[derive(Debug)]
struct Stub {
    cluster: Mutex<Cluster>,
    reviews: AtomicUsize,
}

impl Stub {
    fn set(&self, cluster: Cluster) {
        *self.cluster.lock().unwrap_or_else(PoisonError::into_inner) = cluster;
    }

    fn reviews(&self) -> usize {
        self.reviews.load(Ordering::SeqCst)
    }
}

/// The account a token names; the stub trusts it, as the cluster trusts what it signed.
#[derive(serde::Deserialize)]
struct Named {
    sub: String,
}

async fn review(
    State(stub): State<Arc<Stub>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    stub.reviews.fetch_add(1, Ordering::SeqCst);
    let cluster = *stub.cluster.lock().unwrap_or_else(PoisonError::into_inner);
    let token = body["spec"]["token"].as_str().unwrap();
    let account = jsonwebtoken::dangerous::insecure_decode::<Named>(token)
        .unwrap()
        .claims
        .sub;
    match cluster {
        Cluster::Accepting => (
            StatusCode::CREATED,
            Json(json!({"status": {
                "authenticated": true,
                "audiences": body["spec"]["audiences"],
                "user": {
                    "username": account,
                    "extra": {"authentication.kubernetes.io/pod-name": ["route-register-1"]},
                },
            }})),
        ),
        Cluster::Refusing => (
            StatusCode::CREATED,
            Json(json!({"status": {"authenticated": false, "error": "refused"}})),
        ),
        Cluster::Failing => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))),
    }
}

/// Serves the stub on a free loopback port and returns the base URL.
#[expect(
    clippy::disallowed_methods,
    reason = "a test serves on a free loopback port"
)]
async fn serve(stub: Arc<Stub>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api = Router::new()
        .route("/apis/authentication.k8s.io/v1/tokenreviews", post(review))
        .with_state(stub);
    drop(tokio::spawn(async move {
        axum::serve(listener, api).await.unwrap();
    }));
    base
}

struct Fixture {
    app: Router,
    stub: Arc<Stub>,
    pool: PgPool,
}

fn seed(principal: &str, role: AutomationRole) -> PrincipalSeed {
    PrincipalSeed {
        principal: ServiceName::new(principal).unwrap(),
        role,
    }
}

/// The application with an administrator, the route registrar `users` and the policy drill
/// `drill`.
async fn fixture(pool: &PgPool, name: &str) -> Fixture {
    let mut config = config(name, &TestKey::generate());
    config.database.url = database_url(pool).await;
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
    let stub = Arc::new(Stub {
        cluster: Mutex::new(Cluster::Accepting),
        reviews: AtomicUsize::new(0),
    });
    let settings = KubernetesSettings {
        api_base: serve(Arc::clone(&stub)).await,
        token_file: None,
        ca_file: None,
        watch_timeout: Duration::from_secs(1),
    };
    let bindings = [format!("users={USERS}"), format!("drill={DRILL}")]
        .iter()
        .map(|entry| ServiceAccountBinding::parse(entry).unwrap())
        .collect();
    let mut adapters = Adapters::connect(&config).unwrap();
    adapters.tokens = token_repository(&config, verifier, &clock, pool);
    adapters.clock = clock;
    adapters.service_accounts = Some(ServiceAccountAdapters {
        trust: ServiceAccountTrust::new("iam-control".to_owned(), bindings).unwrap(),
        review: Arc::new(KubernetesTokenReviewer::new(&settings).unwrap()),
        revocations: Arc::new(PgRevocationView::new(pool.clone())),
    });
    let administrator = SubjectRef::service(ServiceName::new("administrator").unwrap());
    bootstrap_administrator(&adapters, administrator)
        .await
        .unwrap();
    let seeds = [
        seed("users", AutomationRole::RouteRegistrar),
        seed("drill", AutomationRole::PolicyDrill),
    ];
    assert_eq!(
        seed_principals(&adapters, &seeds).await.unwrap(),
        [Bootstrapped::Now, Bootstrapped::Now]
    );
    assert_eq!(
        seed_principals(&adapters, &seeds).await.unwrap(),
        [Bootstrapped::Before, Bootstrapped::Before]
    );
    adapters.write_unit_of_work = Arc::clone(&adapters.unit_of_work);
    Fixture {
        app: router(adapters, &config).unwrap(),
        stub,
        pool: pool.clone(),
    }
}

fn claims(account: &str) -> Value {
    json!({
        "iss": "https://kubernetes.default.svc.cluster.local",
        "aud": ["iam-control"],
        "sub": account,
        "jti": "job-token-1",
        "iat": NOW - 10,
        "exp": NOW + 590,
    })
}

/// The claims as a token of a key that only the cluster knows.
fn projected(claims: &Value) -> String {
    let key = jsonwebtoken::EncodingKey::from_secret(b"the cluster key").unwrap();
    jsonwebtoken::encode(&jsonwebtoken::Header::default(), claims, &key).unwrap()
}

struct Reply {
    status: StatusCode,
    etag: Option<String>,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap()
    }
}

impl Fixture {
    async fn send(
        &self,
        (method, path): (Method, &str),
        token: &str,
        if_match: Option<&str>,
        body: Option<&Value>,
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
        let response = self
            .app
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
            text: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn create_upstream(&self, service: &str, token: &str) -> Reply {
        let body = json!({
            "name": service,
            "namespace": service,
            "service": service,
            "catalogService": service,
            "port": 8080,
            "protocol": "h2c",
        });
        self.send((Method::POST, "/api/upstreams"), token, None, Some(&body))
            .await
    }

    /// Reads the stored set of the host and applies `routes` over it, as the route Job does.
    async fn apply(&self, token: &str, routes: &Value) -> Reply {
        let stored = self.send((Method::GET, HOST), token, None, None).await;
        assert_eq!(stored.status, StatusCode::OK, "{}", stored.text);
        let body = json!({ "routes": routes });
        self.send(
            (Method::PUT, HOST),
            token,
            stored.etag.as_deref(),
            Some(&body),
        )
        .await
    }

    async fn policy_version(&self) -> i64 {
        sqlx::query_scalar("SELECT version FROM iam_policy_epoch")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_listed_account_applies_its_routes_and_a_repeat_creates_no_policy_version(pool: PgPool) {
    let fixture = fixture(&pool, "account-routes").await;
    let token = projected(&claims(USERS));

    let upstream = fixture.create_upstream("users", &token).await;
    assert_eq!(upstream.status, StatusCode::CREATED, "{}", upstream.text);
    let routes = json!([{
        "methods": ["GET"],
        "pathPattern": "/api/users/{id}",
        "service": "users",
        "upstreamId": upstream.json()["id"],
    }]);
    let first = fixture.apply(&token, &routes).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text);
    let version = fixture.policy_version().await;
    let repeat = fixture.apply(&token, &routes).await;

    assert_eq!(repeat.status, StatusCode::OK, "{}", repeat.text);
    assert_eq!(fixture.policy_version().await, version);
    assert_eq!(fixture.stub.reviews(), 1);
    let actor: String = sqlx::query_scalar(
        "SELECT actor FROM iam_security_audit_events WHERE action = 'route_configuration.apply'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(actor, "service:users");
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_route_registrar_reaches_nothing_but_its_own_service(pool: PgPool) {
    let fixture = fixture(&pool, "account-scope").await;
    let token = projected(&claims(USERS));
    let version = fixture.policy_version().await;

    let foreign = fixture.create_upstream("notes", &token).await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN, "{}", foreign.text);
    for (method, path) in [
        (Method::POST, "/api/policy-resyncs"),
        (Method::GET, "/api/policy-status"),
        (Method::GET, "/api/roles"),
        (Method::POST, "/api/roles"),
        (Method::GET, "/api/user-roles"),
    ] {
        let reply = fixture
            .send((method.clone(), path), &token, None, Some(&json!({})))
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
    assert_eq!(fixture.policy_version().await, version);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_policy_drill_starts_a_resync_and_writes_nothing_else(pool: PgPool) {
    let fixture = fixture(&pool, "account-drill").await;
    let token = projected(&claims(DRILL));

    let resync = fixture
        .send(
            (Method::POST, "/api/policy-resyncs"),
            &token,
            None,
            Some(&json!({"reason": "The weekly drill of the state topic."})),
        )
        .await;
    assert_eq!(resync.status, StatusCode::ACCEPTED, "{}", resync.text);
    let status = fixture
        .send((Method::GET, "/api/policy-status"), &token, None, None)
        .await;
    assert_eq!(status.status, StatusCode::OK, "{}", status.text);
    let upstream = fixture.create_upstream("drill", &token).await;
    assert_eq!(upstream.status, StatusCode::FORBIDDEN);
    for (method, path) in [(Method::GET, HOST), (Method::POST, "/api/roles")] {
        let reply = fixture
            .send((method.clone(), path), &token, None, Some(&json!({})))
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_token_that_is_not_for_this_api_is_401_without_a_review(pool: PgPool) {
    let fixture = fixture(&pool, "account-foreign").await;
    let version = fixture.policy_version().await;

    for (claim, value) in [
        ("sub", json!("system:serviceaccount:users:default")),
        ("aud", json!(["https://kubernetes.default.svc"])),
        ("exp", json!(NOW)),
    ] {
        let mut claims = claims(USERS);
        claims[claim] = value;
        let token = projected(&claims);

        let reply = fixture.create_upstream("users", &token).await;

        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{claim}");
        assert!(!reply.text.contains(&token), "{}", reply.text);
    }
    assert_eq!(fixture.stub.reviews(), 0);
    assert_eq!(fixture.policy_version().await, version);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_token_that_the_cluster_does_not_confirm_changes_nothing(pool: PgPool) {
    let fixture = fixture(&pool, "account-refused").await;
    let version = fixture.policy_version().await;
    let accepted = projected(&claims(USERS));
    fixture.stub.set(Cluster::Refusing);

    let refused = fixture.create_upstream("users", &accepted).await;

    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(!refused.text.contains(&accepted), "{}", refused.text);
    assert_eq!(fixture.policy_version().await, version);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_unreachable_token_review_is_503_and_never_allows(pool: PgPool) {
    let fixture = fixture(&pool, "account-unavailable").await;
    let version = fixture.policy_version().await;
    let token = projected(&claims(USERS));
    fixture.stub.set(Cluster::Failing);

    let unavailable = fixture.create_upstream("users", &token).await;

    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!unavailable.text.contains(&token), "{}", unavailable.text);
    assert_eq!(fixture.policy_version().await, version);
    fixture.stub.set(Cluster::Accepting);
    assert_eq!(
        fixture.create_upstream("users", &token).await.status,
        StatusCode::CREATED
    );
}
