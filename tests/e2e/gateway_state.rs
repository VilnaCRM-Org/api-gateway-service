//! The in-process gateway of the FR-5 scenario: the production pipeline over a snapshot that the
//! builder rebuilt from the state rows of the scenario database (the rows the relay publishes to
//! the policy topic), in front of the scenario's `iam-control`, which is served on a loopback
//! socket. The routes, the upstream, the catalogue, the role and the assignment of the
//! administrator all come from the state that `iam-bootstrap --iam-host` wrote.
//!
//! The docs scenarios of ADR 0033 use the same pipeline with the prebuilt merged `OpenAPI`
//! document of one docs host, as `GATEWAY_DOCS_HOSTS` configures the public listener: see
//! [`docs_reply`].

use std::net::SocketAddr;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use iam_application::{
    EndpointDirectory, FreshnessState, GraphQlRequestAnalyzer, ParseBudgetSettings,
    RequestAuthorizer, ZoneSource,
};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    BootClock as _, DocumentCache, EndpointConditions, EndpointParts, EndpointSlice, FreshnessRule,
    LogEpoch, PolicyDigestValue, PolicyVersion, PolicyView, RelayEpoch, RevocationView, RouteHost,
    StateKey, TokenMemo, TokenRepository, UpstreamEndpoint, VersionedRecord, WatchTarget,
};
use iam_infrastructure::{
    ApplyOutcome, ArcSwapPolicySnapshot, CachingTokenRepository, DocumentCacheSettings,
    JsonStateRecordCodec, MatchitRouteTableCompiler, MokaDocumentCache, MokaTokenMemo,
    PUBLISH_INTERVAL, PolicySnapshotBuilder, Sha256PolicyDigest, SnapshotPorts,
    SnapshotRevocationView, TokenMemoSettings,
};
use service::bootstrap::gateway::docs::DocsCatalog;
use service::bootstrap::gateway::pipeline::{Forwarder, Pipeline, UnauditedCommands, router};
use service::bootstrap::gateway::upstream::HyperUpstreamForwarder;
use service::bootstrap::{Adapters, router as iam_router};
use service::config::Config;
use shared_domain::{Clock, CommandBus};
use shared_infrastructure::clock::SystemClock;
use sqlx::postgres::{PgConnectOptions, PgRow};
use sqlx::{ConnectOptions as _, Row as _};
use test_support::boot_clock::FakeBootClock;
use test_support::id::SequenceUuidGenerator;
use test_support::rng::FakeRng;
use tower::ServiceExt as _;

use crate::gateway_proxy::{GatewayReply, bound};

/// The namespace and the Service of the seeded upstream `iam-control`.
const NAMESPACE: &str = "iam";
const SERVICE: &str = "iam-control";

/// The hard bound of the freshness rule of the gateway.
const HARD_BOUND: Duration = Duration::from_secs(15);

/// A gateway built from the state of a scenario database, with `iam-control` behind it.
#[derive(Debug)]
pub(crate) struct StateGateway {
    router: Router,
    host: String,
}

/// One state row of the policy topic as the relay would publish it.
fn record_of(row: &PgRow) -> VersionedRecord {
    let key: String = row.try_get("record_key").expect("a record key");
    let digest: Vec<u8> = row.try_get("digest_after").expect("a digest");
    let seq: i32 = row.try_get("seq").expect("a sequence");
    let count: i32 = row.try_get("count").expect("a count");
    VersionedRecord {
        key: StateKey::parse(&key).expect("a state key"),
        payload: row.try_get("payload").expect("a payload"),
        version: PolicyVersion::new(row.try_get("policy_version").expect("a version"))
            .expect("a policy version"),
        seq: u32::try_from(seq).expect("a sequence"),
        count: u32::try_from(count).expect("a count"),
        digest_after: PolicyDigestValue::new(&digest).expect("a digest"),
        log_epoch: LogEpoch::new(row.try_get("log_epoch").expect("a log epoch"))
            .expect("a log epoch"),
        relay_epoch: RelayEpoch::new(1).expect("a relay epoch"),
    }
}

/// The snapshot that the builder publishes after the state rows of the database, in the order of
/// the outbox.
async fn snapshot_of(url: &str) -> Arc<ArcSwapPolicySnapshot> {
    let mut connection = PgConnectOptions::from_str(url)
        .expect("valid database URL")
        .connect()
        .await
        .expect("connect to the scenario database");
    let rows = sqlx::query(
        "SELECT record_key, payload, policy_version, seq, count, digest_after, log_epoch \
         FROM iam_outbox WHERE kind = 'state' ORDER BY position",
    )
    .fetch_all(&mut connection)
    .await
    .expect("the state rows");
    let cell = Arc::new(ArcSwapPolicySnapshot::new());
    let mut builder = PolicySnapshotBuilder::new(
        SnapshotPorts {
            codec: Arc::new(JsonStateRecordCodec),
            digest: Arc::new(Sha256PolicyDigest),
            compiler: Arc::new(MatchitRouteTableCompiler),
            boot_clock: Arc::new(FakeBootClock::new()),
        },
        Arc::clone(&cell),
        PUBLISH_INTERVAL,
    );
    for row in &rows {
        let outcome = builder.offer(record_of(row));
        assert!(
            matches!(
                outcome,
                ApplyOutcome::Pending { .. } | ApplyOutcome::Applied { .. }
            ),
            "{outcome:?}"
        );
    }
    assert!(
        builder.flush(),
        "the scenario database holds no policy state"
    );
    cell
}

/// A directory that knows no endpoint yet.
fn empty_directory() -> EndpointDirectory {
    EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "platform".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    })
}

/// The directory whose only endpoint of `iam-control` is `address`.
fn directory_of(address: SocketAddr) -> EndpointDirectory {
    let directory = empty_directory();
    directory.replace(
        &WatchTarget {
            namespace: NAMESPACE.to_owned(),
            service: SERVICE.to_owned(),
        },
        vec![EndpointSlice {
            name: "slice".to_owned(),
            endpoints: vec![UpstreamEndpoint::new(EndpointParts {
                address: address.ip().to_string(),
                port: address.port(),
                zone: None,
                pod: None,
                conditions: EndpointConditions::healthy(),
            })],
        }],
    );
    directory
}

/// Serves `app` on a free loopback port.
async fn serve(app: Router) -> SocketAddr {
    let listener = bound().await;
    let address = listener.local_addr().expect("a bound address");
    drop(tokio::spawn(
        async move { axum::serve(listener, app).await },
    ));
    address
}

/// The router of the production pipeline over `view` that authenticates with `adapters` and
/// forwards through `forwarder`.
fn pipeline_over(
    adapters: &Adapters,
    view: &Arc<ArcSwapPolicySnapshot>,
    forwarder: Arc<Forwarder>,
) -> Router {
    router(production_pipeline(adapters, view, forwarder))
}

/// The production pipeline over `view` that authenticates with `adapters` and forwards through
/// `forwarder`.
fn production_pipeline(
    adapters: &Adapters,
    view: &Arc<ArcSwapPolicySnapshot>,
    forwarder: Arc<Forwarder>,
) -> Pipeline {
    let boot = Arc::new(FakeBootClock::new());
    let freshness = Arc::new(FreshnessState::new(
        FreshnessRule::new(HARD_BOUND, Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&boot),
    ));
    let policy: Arc<dyn PolicyView> = Arc::<ArcSwapPolicySnapshot>::clone(view);
    freshness.attach(
        FreshnessProof {
            taken_at: boot.now(),
            watermark: 1,
        },
        policy.current().expect("a published snapshot").version(),
    );
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 1_000,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(&clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(&policy)));
    let tokens = Arc::new(CachingTokenRepository::new(
        Arc::clone(&adapters.access_tokens),
        memo,
        revocations,
    ));
    let token_port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&tokens);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let cache: Arc<dyn DocumentCache> = Arc::new(MokaDocumentCache::new(DocumentCacheSettings {
        capacity_bytes: 1 << 20,
        time_to_idle: Duration::from_mins(1),
    }));
    let authorizer = RequestAuthorizer::new(
        token_port,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        commands,
    )
    .with_graphql(Arc::new(GraphQlRequestAnalyzer::new(
        cache,
        ParseBudgetSettings::default(),
    )));
    Pipeline::new(policy, freshness, tokens, Arc::new(authorizer), forwarder)
}

/// Sends `GET path` with the `Host` header `host` to the public pipeline whose snapshot the builder
/// rebuilt, at this call, from the state rows of the database that `config` names, and whose only
/// docs host is `host`: the merged document of that host is prebuilt from the snapshot before the
/// request, as the prebuild task of the public listener does. The request carries no credential;
/// the gateway answers the docs paths itself and forwards nothing.
pub(crate) async fn docs_reply(config: &Config, host: &str, path: &str) -> GatewayReply {
    let view = snapshot_of(&config.database.url).await;
    let adapters = Adapters::connect(config).await.expect("production wiring");
    let catalog = Arc::new(DocsCatalog::new(vec![
        RouteHost::new(host).expect("a valid docs host"),
    ]));
    let published = view.current().expect("a published snapshot");
    assert!(
        catalog.refresh(published.as_ref()),
        "the documents of the docs host were built"
    );
    let forwarder: Arc<Forwarder> = Arc::new(HyperUpstreamForwarder::new(
        empty_directory().view(),
        true,
        Arc::new(FakeRng::seeded(1)),
    ));
    let pipeline = production_pipeline(&adapters, &view, forwarder).with_docs(catalog);
    let request = Request::builder()
        .method("GET")
        .uri(path)
        .header("host", host)
        .body(Body::empty())
        .expect("a valid request");
    reply_of(router(pipeline), request).await
}

/// The answer of `app` to `request`, read to the end.
async fn reply_of(app: Router, request: Request<Body>) -> GatewayReply {
    let response = app.oneshot(request).await.expect("infallible");
    let status: StatusCode = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    GatewayReply {
        status: status.as_u16(),
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

impl StateGateway {
    /// Builds the gateway of `host` from the state rows of the database that `config` names, with
    /// the production `iam-control` of that database behind its seeded upstream.
    pub(crate) async fn start(config: &Config, host: &str) -> Self {
        let view = snapshot_of(&config.database.url).await;
        let adapters = Adapters::connect(config).await.expect("production wiring");
        let gateway_adapters = Adapters::connect(config).await.expect("production wiring");
        let app = iam_router(adapters, config).expect("assembled router");
        let address = serve(app).await;
        let directory = directory_of(address);
        let forwarder: Arc<Forwarder> = Arc::new(HyperUpstreamForwarder::new(
            directory.view(),
            true,
            Arc::new(FakeRng::seeded(1)),
        ));
        Self {
            router: pipeline_over(&gateway_adapters, &view, forwarder),
            host: host.to_owned(),
        }
    }

    /// Sends the request of the bearer `token` through the gateway.
    pub(crate) async fn send(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: &str,
    ) -> GatewayReply {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", &self.host)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .expect("a valid request");
        reply_of(self.router.clone(), request).await
    }
}
