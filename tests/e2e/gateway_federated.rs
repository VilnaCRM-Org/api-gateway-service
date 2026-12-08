//! The in-process gateway of the federated scenarios (Story 5.4 of issue #27, ADR 0034): the
//! production pipeline and [`HyperUpstreamForwarder`] over a snapshot with the federated routes
//! `POST /graphql` and `POST /trusted/graphql` (flagged `trustedDocumentsOnly`, Story 7.5), the
//! golden supergraph of Story 3.4 and one trusted document, forwarding allowed requests to a fake
//! router on a loopback socket, the `GATEWAY_ROUTER_URL` of the scenario. No database is involved:
//! the decision and the forwarding come from the snapshot alone.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use http_body_util::BodyExt as _;
use iam_application::{
    EndpointDirectory, FreshnessState, GraphQlRequestAnalyzer, ParseBudgetSettings,
    RequestAuthorizer, ZoneSource,
};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AccessTokenVerifier, AssignmentScope, AssignmentState, BootClock as _, BootInstant,
    CatalogueEntryState, ChunkId, CompiledRoleSet, DocumentCache, DocumentHash, FreshnessRule,
    GrantStatus, HttpMethod, PermissionGrant, PolicyVersion, PolicyView, PublishedSupergraph,
    RevocationView, RouteFlag, RouteFlags, RouteState, ServiceName, SubjectRef, TokenMemo,
    TokenRepository, UpstreamState, WatchTarget,
};
use iam_infrastructure::{
    CachingTokenRepository, DocumentCacheSettings, MokaDocumentCache, MokaTokenMemo,
    SnapshotRevocationView, TokenMemoSettings,
};
use service::bootstrap::gateway::pipeline::{Pipeline, UnauditedCommands, router};
use service::bootstrap::gateway::upstream::HyperUpstreamForwarder;
use shared_domain::{Clock, CommandBus};
use test_support::access_token::FakeAccessTokenVerifier;
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::id::SequenceUuidGenerator;
use test_support::rng::FakeRng;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;
use tower::ServiceExt as _;

use crate::gateway_proxy::{
    GatewayReply, HARD_BOUND, NOW, at, bound, credential, role_id, token_of, user_id,
};

/// The golden supergraph of Story 3.4: the IAM subgraph and the stub service.
const STUB_AND_IAM: &str = include_str!(
    "../../crates/authorization/iam/domain/src/federation/supergraph/fixtures/stub-and-iam.graphql.txt"
);

/// The host of the federated route.
const HOST: &str = "api.example.test";

/// The one subject of the federated scenarios.
const SUBJECT: &str = "customer";

/// The trusted document of the snapshot.
const TRUSTED_DOCUMENT: &str = "{ projects { name } }";

/// The sha256 of [`TRUSTED_DOCUMENT`].
const TRUSTED_HASH: &str = "cd6a30294c5d107c0c8bd37fab041ef859351496f25b2717b36a10ddc61a7b35";

/// What the fake router saw of one request.
#[derive(Debug, Clone)]
pub(crate) struct RouterCall {
    pub(crate) peer: SocketAddr,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
}

/// The requests the fake router received, in order.
#[derive(Debug, Clone, Default)]
struct Calls(Arc<Mutex<Vec<RouterCall>>>);

async fn record(
    State(calls): State<Calls>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let body = body.collect().await.expect("a body").to_bytes();
    calls
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(RouterCall {
            peer,
            headers: parts.headers,
            body,
        });
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        r#"{"data":{"projects":[]}}"#,
    )
        .into_response()
}

/// The federated gateway of a scenario, with the calls of its fake router.
#[derive(Debug)]
pub(crate) struct FederatedGateway {
    router: Router,
    calls: Calls,
}

/// The catalogue of the stub service: the fields the scenarios select.
fn stub_catalogue() -> Vec<CatalogueEntryState> {
    let field = |key: &str, return_type: &str| CatalogueEntryState {
        key: key.to_owned(),
        sensitive: false,
        audit_always: false,
        return_type: Some(return_type.to_owned()),
        possible_types: Vec::new(),
    };
    vec![
        field("gql:stub:Query.projects", "Project"),
        field("gql:stub:Project.id", "ID"),
        field("gql:stub:Project.name", "String"),
        field("gql:stub:Subscription.projectChanged", "Project"),
    ]
}

/// The route `POST {path}` of the service `federation` on `upstream`, flagged `graphql`,
/// `federated` and, when `trusted_only`, `trustedDocumentsOnly`.
fn federated_route(
    rng: &mut TestRng,
    path: &str,
    upstream: &UpstreamState,
    trusted_only: bool,
) -> RouteState {
    let mut draft = route_draft(HOST, path, &[HttpMethod::Post], "federation", upstream.id);
    draft.flags = RouteFlags::default()
        .with(RouteFlag::Graphql, true)
        .with(RouteFlag::Federated, true)
        .with(RouteFlag::TrustedDocumentsOnly, trusted_only);
    RouteState::of(route(rng, &draft).parts())
}

/// The snapshot of the routes `POST /graphql` and `POST /trusted/graphql` (flagged
/// `trustedDocumentsOnly`) of the service `federation` on the upstream `router`, which forwards
/// credentials, with the golden supergraph and [`TRUSTED_DOCUMENT`] registered, where the subject
/// holds `keys`.
fn snapshot(keys: &[String]) -> GatewaySnapshot {
    let mut rng = TestRng::from_env();
    let upstream =
        UpstreamState::of(upstream_forwarding(&mut rng, "router", "federation", true).parts());
    let open = federated_route(&mut rng, "/graphql", &upstream, false);
    let trusted = federated_route(&mut rng, "/trusted/graphql", &upstream, true);
    let grants = keys.iter().map(|key| {
        (
            PermissionGrant::parse(key).expect("a permission key"),
            GrantStatus::Active,
        )
    });
    GatewaySnapshot::at(PolicyVersion::new(7).expect("a version"))
        .with_upstream(upstream)
        .with_catalogue(
            ServiceName::new("stub").expect("a service name"),
            stub_catalogue(),
        )
        .with_route(open)
        .with_route(trusted)
        .with_trusted_document(
            DocumentHash::new(TRUSTED_HASH).expect("a hash"),
            TRUSTED_DOCUMENT,
        )
        .with_supergraph(PublishedSupergraph {
            hash: ChunkId::new("a1").expect("a hash"),
            text: Arc::from(STUB_AND_IAM),
        })
        .with_assignments(
            SubjectRef::user(user_id(0)),
            vec![AssignmentState {
                role: role_id(0),
                scope: AssignmentScope::Global,
                expires_at_micros: None,
            }],
        )
        .with_role_set(role_id(0), CompiledRoleSet::compile(grants))
}

/// The freshness of a pod that has just proven its snapshot.
fn fresh() -> Arc<FreshnessState> {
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
        PolicyVersion::new(7).expect("a version"),
    );
    freshness
}

/// The tokens of the gateway: the subject's credential, verified against `policy`.
fn tokens(policy: &Arc<dyn PolicyView>, clock: &Arc<dyn Clock>) -> Arc<CachingTokenRepository> {
    let verifier: Arc<dyn AccessTokenVerifier> =
        Arc::new(FakeAccessTokenVerifier::new().accepting(&credential(SUBJECT), token_of(0)));
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 1_000,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(policy)));
    Arc::new(CachingTokenRepository::new(verifier, memo, revocations))
}

/// The production forwarder whose only endpoint is the router at `address`.
fn forwarder(address: SocketAddr) -> Arc<HyperUpstreamForwarder> {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "platform".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    Arc::new(
        HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(1)))
            .with_router(Some(address)),
    )
}

/// The router of the production pipeline over the snapshot where the subject holds `keys`.
fn pipeline(keys: &[String], address: SocketAddr) -> Router {
    let view = Arc::new(CountingPolicyView::serving(snapshot(keys)));
    let policy: Arc<dyn PolicyView> = view;
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(at(NOW)));
    let tokens = tokens(&policy, &clock);
    let token_port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&tokens);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let cache: Arc<dyn DocumentCache> = Arc::new(MokaDocumentCache::new(DocumentCacheSettings {
        capacity_bytes: 1 << 20,
        time_to_idle: Duration::from_mins(1),
    }));
    let analyzer = GraphQlRequestAnalyzer::new(cache, ParseBudgetSettings::default());
    let authorizer = RequestAuthorizer::new(
        token_port,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        commands,
    )
    .with_graphql(Arc::new(analyzer));
    router(Pipeline::new(
        policy,
        fresh(),
        tokens,
        Arc::new(authorizer),
        forwarder(address),
    ))
}

impl FederatedGateway {
    /// Serves the fake router and builds the gateway in front of it, where the subject holds
    /// `keys`.
    pub(crate) async fn start(keys: &[String]) -> Self {
        let calls = Calls::default();
        let fake = Router::new().fallback(record).with_state(calls.clone());
        let listener = bound().await;
        let address = listener.local_addr().expect("a bound address");
        drop(tokio::spawn(async move {
            axum::serve(
                listener,
                fake.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        }));
        Self {
            router: pipeline(keys, address),
            calls,
        }
    }

    /// The requests that reached the fake router.
    pub(crate) fn router_calls(&self) -> Vec<RouterCall> {
        self.calls
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Posts `body` to `path`, with the subject's bearer token when `authenticated`.
    pub(crate) async fn post(&self, path: &str, authenticated: bool, body: &str) -> GatewayReply {
        let mut builder = Request::post(path)
            .header("host", HOST)
            .header(CONTENT_TYPE, "application/json");
        if authenticated {
            builder = builder.header(AUTHORIZATION, format!("Bearer {}", credential(SUBJECT)));
        }
        let request = builder
            .body(Body::from(body.to_owned()))
            .expect("a valid request");
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("infallible");
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("a body")
            .to_bytes();
        GatewayReply {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    /// The bearer token the subject sends.
    pub(crate) fn bearer() -> String {
        format!("Bearer {}", credential(SUBJECT))
    }

    /// The subject id the router must receive in `X-IAM-Subject`.
    pub(crate) fn subject_id() -> String {
        user_id(0).to_string()
    }
}
