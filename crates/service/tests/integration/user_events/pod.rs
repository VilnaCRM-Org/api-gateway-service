//! An in-process gateway pod over the compose broker: it bootstraps from a policy topic, follows
//! it, and serves the production pipeline over its snapshot with a forwarder that answers 200.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_application::{FreshnessState, RequestAuthorizer};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AccessToken, AccessTokenVerifier, BootClock as _, ForwardError, FreshnessRule, PolicyVersion,
    PolicyView, RevocationView, TokenMemo, TokenRepository, UpstreamForwarder, UpstreamTarget,
};
use iam_infrastructure::{
    ArcSwapPolicySnapshot, CachingTokenRepository, MokaTokenMemo, SnapshotRevocationView,
    TokenMemoSettings,
};
use service::bootstrap::gateway::pipeline::{Pipeline, UnauditedCommands, router};
use service::bootstrap::gateway::policy::start_policy;
use service::bootstrap::{TaskMode, TaskStop, TaskSupervisor};
use shared_domain::{Clock, CommandBus};
use shared_infrastructure::clock::SystemClock;
use test_support::access_token::FakeAccessTokenVerifier;
use test_support::boot_clock::FakeBootClock;
use test_support::id::SequenceUuidGenerator;
use tokio::sync::{oneshot, watch};
use tower::ServiceExt as _;

use crate::gateway_bootstrap::{BOUND, following_adapters, serves};

/// The host of the IAM routes that the bootstrap seeds in these tests.
pub(super) const HOST: &str = "iam.example.test";

/// An upstream that answers every request 200.
#[derive(Debug)]
struct Upstream;

#[async_trait::async_trait]
impl UpstreamForwarder for Upstream {
    type Request = Request<Body>;
    type Response = Response;

    async fn forward(
        &self,
        _target: UpstreamTarget,
        _request: Request<Body>,
    ) -> Result<Response, ForwardError> {
        Ok(StatusCode::OK.into_response())
    }
}

/// What asks a gateway pod for a status: the router of its pipeline, which answers on any thread
/// and any runtime.
#[derive(Debug, Clone)]
pub(super) struct Probe {
    router: Router,
}

impl Probe {
    /// The status of `GET /api/roles` of the IAM host with the bearer `credential`.
    pub(super) async fn status_of(&self, credential: &str) -> StatusCode {
        let request = Request::get("/api/roles")
            .header("host", HOST)
            .header(AUTHORIZATION, format!("Bearer {credential}"))
            .body(Body::empty())
            .unwrap();
        self.router.clone().oneshot(request).await.unwrap().status()
    }
}

/// A gateway pod that follows a policy topic.
#[derive(Debug)]
pub(super) struct Pod {
    probe: Probe,
    stop: watch::Sender<bool>,
    tasks: TaskSupervisor,
    _death: oneshot::Receiver<()>,
}

/// The pipeline over `view`, authenticating the credentials of `tokens` and forwarding to a
/// upstream that answers 200.
fn pipeline_over(view: Arc<dyn PolicyView>, tokens: &[(String, AccessToken)]) -> Router {
    let boot = Arc::new(FakeBootClock::new());
    let freshness = Arc::new(FreshnessState::new(
        FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&boot),
    ));
    freshness.attach(
        FreshnessProof {
            taken_at: boot.now(),
            watermark: 1,
        },
        PolicyVersion::new(1).unwrap(),
    );
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let verifier = tokens.iter().fold(
        FakeAccessTokenVerifier::new(),
        |verifier, (credential, token)| verifier.accepting(credential, token.clone()),
    );
    let verifier: Arc<dyn AccessTokenVerifier> = Arc::new(verifier);
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 1_000,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(&clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(&view)));
    let repository = Arc::new(CachingTokenRepository::new(verifier, memo, revocations));
    let port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&repository);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let authorizer = RequestAuthorizer::new(
        port,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(1)),
        commands,
    );
    router(Pipeline::new(
        view,
        freshness,
        repository,
        Arc::new(authorizer),
        Arc::new(Upstream),
    ))
}

impl Pod {
    /// Starts a pod on `topic` that serves `version` once it has bootstrapped, and authenticates
    /// the credentials of `tokens`.
    pub(super) async fn start(topic: &str, version: i64, tokens: &[(String, AccessToken)]) -> Self {
        let (adapters, _captures) = following_adapters(topic);
        let (stop, stopping) = watch::channel(false);
        let mut tasks = TaskSupervisor::new(TaskMode::Test, stopping);
        let death = start_policy(&adapters, &mut tasks).unwrap();
        serves(&adapters, version).await;
        let view: Arc<dyn PolicyView> = Arc::<ArcSwapPolicySnapshot>::clone(&adapters.cell);
        Self {
            probe: Probe {
                router: pipeline_over(view, tokens),
            },
            stop,
            tasks,
            _death: death,
        }
    }

    /// The status of `GET /api/roles` of the IAM host with the bearer `credential`.
    pub(super) async fn status_of(&self, credential: &str) -> StatusCode {
        self.probe.status_of(credential).await
    }

    /// A probe of the pod that can ask it from another thread.
    pub(super) fn probe(&self) -> Probe {
        self.probe.clone()
    }

    /// Stops the pod.
    pub(super) async fn stop(self) {
        self.stop.send_replace(true);
        assert_eq!(self.tasks.stop(BOUND).await, TaskStop::Drained);
    }
}
