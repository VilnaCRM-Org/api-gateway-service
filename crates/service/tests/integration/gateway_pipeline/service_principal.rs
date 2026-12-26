//! The principal that an upstream receives (FR-90) when a service or a user calls through the
//! pipeline. A forwarder that records the headers it receives stands for the upstream.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_application::{FreshnessState, RequestAuthorizer};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AccessToken, AccessTokenParts, AccessTokenVerifier, AssignmentScope, AssignmentState,
    BootClock as _, BootInstant, CompiledRoleSet, ForwardError, FreshnessRule, GrantStatus,
    HttpMethod, PermissionGrant, PolicyVersion, PolicyView, RevocationView, RoleId, RouteState,
    ServiceName, SubjectId, SubjectRef, TokenId, TokenMemo, TokenRepository, UpstreamForwarder,
    UpstreamState, UpstreamTarget,
};
use iam_infrastructure::{
    CachingTokenRepository, MokaTokenMemo, SnapshotRevocationView, TokenMemoSettings,
};
use service::bootstrap::gateway::pipeline::{ClientAddress, Pipeline, UnauditedCommands, router};
use shared_domain::{Clock, CommandBus, Uuid};
use test_support::access_token::FakeAccessTokenVerifier;
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::id::SequenceUuidGenerator;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream;
use tower::ServiceExt as _;

use super::{GOOD, HARD_BOUND, HOST, NOW, ROLE, USER, at, entry, token};

const SERVICE: &str = "billing";
const SERVICE_TOKEN: &str = "service.token.value";
const PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3));

fn service_token() -> AccessToken {
    AccessToken::new(AccessTokenParts {
        subject: SubjectId::Service(ServiceName::new(SERVICE).unwrap()),
        session: None,
        token_id: TokenId::new("service-token-1").unwrap(),
        roles: vec!["ROLE_SERVICE".to_owned()],
        issued_at: at(NOW - 60),
        expires_at: at(NOW + 540),
    })
}

fn verifier() -> FakeAccessTokenVerifier {
    FakeAccessTokenVerifier::new()
        .accepting(GOOD, token(USER, "session-1"))
        .accepting(SERVICE_TOKEN, service_token())
}

/// The snapshot of the upstream `users` with the route `GET /api/users/{id}`, whose key is held by
/// the user `USER` and by the service `billing`.
fn snapshot(rng: &mut TestRng) -> GatewaySnapshot {
    let users = UpstreamState::of(upstream(rng, "users", "users").parts());
    let role = RoleId::parse(ROLE).unwrap();
    let granted = CompiledRoleSet::compile([(
        PermissionGrant::parse("rest:users:GET /api/users/{}").unwrap(),
        GrantStatus::Active,
    )]);
    let users_route = route_draft(
        HOST,
        "/api/users/{id}",
        &[HttpMethod::Get],
        "users",
        users.id,
    );
    let assignment = || {
        vec![AssignmentState {
            role,
            scope: AssignmentScope::Global,
            expires_at_micros: None,
        }]
    };
    GatewaySnapshot::at(PolicyVersion::new(7).unwrap())
        .with_upstream(users)
        .with_route(RouteState::of(route(rng, &users_route).parts()))
        .with_catalogue(
            ServiceName::new("users").unwrap(),
            vec![entry("rest:users:GET /api/users/{}")],
        )
        .with_assignments(SubjectRef::user(Uuid::parse(USER).unwrap()), assignment())
        .with_assignments(
            SubjectRef::service(ServiceName::new(SERVICE).unwrap()),
            assignment(),
        )
        .with_role_set(role, granted)
}

/// What the upstream received.
#[derive(Debug, Default)]
struct Upstream {
    seen: Mutex<Vec<(String, HeaderMap)>>,
}

impl Upstream {
    fn received(&self) -> Vec<(String, HeaderMap)> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait::async_trait]
impl UpstreamForwarder for Upstream {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        _target: UpstreamTarget,
        request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((request.uri().to_string(), request.headers().clone()));
        Ok(StatusCode::OK.into_response())
    }
}

/// A listener of the gateway: its router and the upstream behind it.
struct Listener {
    router: Router,
    upstream: Arc<Upstream>,
}

impl Listener {
    async fn send(&self, request: Request<Body>) -> Response {
        self.router.clone().oneshot(request).await.unwrap()
    }
}

/// The pipeline over one snapshot.
fn listener() -> Listener {
    let mut rng = TestRng::from_env();
    let view = Arc::new(CountingPolicyView::serving(snapshot(&mut rng)));
    let boot = Arc::new(FakeBootClock::starting_at(BootInstant::from_elapsed(
        Duration::from_secs(100),
    )));
    let freshness = Arc::new(FreshnessState::new(
        FreshnessRule::new(HARD_BOUND, Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&boot),
    ));
    freshness.attach(
        FreshnessProof {
            taken_at: boot.now(),
            watermark: 1,
        },
        PolicyVersion::new(7).unwrap(),
    );
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(at(NOW)));
    let policy: Arc<dyn PolicyView> = Arc::<CountingPolicyView>::clone(&view);
    let verifier: Arc<dyn AccessTokenVerifier> = Arc::new(verifier());
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 1_000,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(&clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(&policy)));
    let tokens = Arc::new(CachingTokenRepository::new(verifier, memo, revocations));
    let token_port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&tokens);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let authorizer = RequestAuthorizer::new(
        token_port,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        commands,
    );
    let upstream = Arc::new(Upstream::default());
    let pipeline = Pipeline::new(
        policy,
        freshness,
        tokens,
        Arc::new(authorizer),
        Arc::<Upstream>::clone(&upstream),
    );
    Listener {
        router: router(pipeline),
        upstream,
    }
}

fn call(path: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::get(path).header("host", HOST);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let mut request = builder.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ClientAddress::from(SocketAddr::new(PEER, 40_000)));
    request
}

fn text<'headers>(headers: &'headers HeaderMap, name: &str) -> Option<&'headers str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

#[tokio::test]
async fn a_service_reaches_the_upstream_as_a_service_principal() {
    let gateway = listener();

    let response = gateway
        .send(call("/api/users/1", Some(SERVICE_TOKEN)))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let received = gateway.upstream.received();
    let (uri, headers) = received.first().unwrap();
    assert_eq!(uri, "/api/users/1");
    assert_eq!(text(headers, "x-iam-subject"), Some(SERVICE));
    assert_eq!(text(headers, "x-iam-subject-kind"), Some("service"));
    assert_eq!(text(headers, "x-forwarded-for"), Some("10.1.2.3"));
}

#[tokio::test]
async fn a_user_token_that_a_service_forwards_reaches_the_upstream_as_the_user() {
    let gateway = listener();

    let response = gateway.send(call("/api/users/1", Some(GOOD))).await;

    assert_eq!(response.status(), StatusCode::OK);
    let received = gateway.upstream.received();
    let (_uri, headers) = received.first().unwrap();
    assert_eq!(text(headers, "x-iam-subject"), Some(USER));
    assert_eq!(text(headers, "x-iam-subject-kind"), Some("user"));
}

#[tokio::test]
async fn a_call_without_a_token_is_401_and_a_forged_principal_header_never_reaches_the_upstream() {
    let gateway = listener();
    let mut forged = call("/api/users/1", None);
    forged
        .headers_mut()
        .insert("x-iam-subject", "forged-subject".parse().unwrap());
    forged
        .headers_mut()
        .insert("x-iam-subject-kind", "service".parse().unwrap());

    let without_token = gateway.send(call("/api/users/1", None)).await;
    let forged_without_token = gateway.send(forged).await;

    assert_eq!(without_token.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(forged_without_token.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(gateway.upstream.received().len(), 0);
}

#[tokio::test]
async fn a_forged_principal_header_with_a_valid_token_is_replaced_by_the_gateway() {
    let gateway = listener();
    let mut forged = call("/api/users/1", Some(SERVICE_TOKEN));
    forged
        .headers_mut()
        .insert("x-iam-subject", "forged-subject".parse().unwrap());

    let response = gateway.send(forged).await;

    assert_eq!(response.status(), StatusCode::OK);
    let received = gateway.upstream.received();
    let (_uri, headers) = received.first().unwrap();
    assert_eq!(headers.get_all("x-iam-subject").iter().count(), 1);
    assert_eq!(text(headers, "x-iam-subject"), Some(SERVICE));
}
