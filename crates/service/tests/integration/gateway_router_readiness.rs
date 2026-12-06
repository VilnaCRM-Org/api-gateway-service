//! The readiness of the router sidecar in the probes of the gateway (Story 5.7 of issue #27,
//! FR-32, NFR-19): the probe router of production over a started pod and the pooled forwarder of
//! production, against a fake router on a loopback socket whose readiness answer, delay and call
//! count the tests control.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::uri::PathAndQuery;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use http_body_util::BodyExt as _;
use iam_application::{EndpointDirectory, FreshnessState, PodProbes, PodStatus, ZoneSource};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{BootClock as _, FreshnessRule, PolicyVersion, WatchTarget};
use service::bootstrap::gateway::probe::router_with_sidecar;
use service::bootstrap::gateway::router_readiness::{ForwarderRouterProbe, RouterReadiness};
use service::bootstrap::gateway::upstream::HyperUpstreamForwarder;
use test_support::boot_clock::FakeBootClock;
use test_support::policy_view::{EmptySnapshot, FakePolicyView};
use test_support::rng::FakeRng;
use tokio::net::TcpListener;
use tokio::time::Instant;
use tower::ServiceExt as _;

/// What the fake router answers on `GET /readiness`, after how long, and how often it was asked.
#[derive(Debug, Default)]
struct FakeRouter {
    status: AtomicU16,
    delay_ms: AtomicU64,
    calls: AtomicUsize,
}

impl FakeRouter {
    fn answering(status: StatusCode, delay: Duration) -> Arc<Self> {
        let router = Arc::new(Self::default());
        router.answer(status);
        router
            .delay_ms
            .store(u64::try_from(delay.as_millis()).unwrap(), Ordering::SeqCst);
        router
    }

    fn answer(&self, status: StatusCode) {
        self.status.store(status.as_u16(), Ordering::SeqCst);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

async fn readiness_route(State(router): State<Arc<FakeRouter>>) -> StatusCode {
    router.calls.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(
        router.delay_ms.load(Ordering::SeqCst),
    ))
    .await;
    StatusCode::from_u16(router.status.load(Ordering::SeqCst)).unwrap()
}

#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake router on a free loopback port"
)]
async fn bound() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

/// Serves the fake router on a free loopback port.
async fn serve(router: &Arc<FakeRouter>) -> SocketAddr {
    let listener = bound().await;
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/readiness", get(readiness_route))
        .with_state(Arc::clone(router));
    drop(tokio::spawn(
        async move { axum::serve(listener, app).await },
    ));
    address
}

/// The probes of a started pod whose own conditions all hold.
fn started_pod() -> Arc<PodProbes> {
    let clock = Arc::new(FakeBootClock::new());
    let state = Arc::new(FreshnessState::new(
        FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&clock),
    ));
    let status = Arc::new(PodStatus::new());
    status.mark_keys_parsed();
    status.mark_config_gates_passed();
    status.mark_bootstrapped();
    state.attach(
        FreshnessProof {
            taken_at: clock.now(),
            watermark: 1,
        },
        PolicyVersion::new(1).unwrap(),
    );
    let view =
        FakePolicyView::with_snapshot(Arc::new(EmptySnapshot::at(PolicyVersion::new(1).unwrap())));
    Arc::new(PodProbes::new(status, state, Arc::new(view)))
}

/// The probe router of a started pod whose router sidecar listens at `address`, or of a pod with
/// no router when `address` is `None` (`GATEWAY_ROUTER_URL` unset).
fn probe_router(address: Option<SocketAddr>) -> Router {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "vilnacrm".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    let forwarder = Arc::new(
        HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(1)))
            .with_router(address),
    );
    let sidecar = address.map(|_| {
        let probe = ForwarderRouterProbe::new(forwarder, PathAndQuery::from_static("/readiness"));
        Arc::new(RouterReadiness::new(Arc::new(probe)))
    });
    router_with_sidecar(started_pod(), sidecar)
}

async fn get_on(router: &Router, path: &str) -> (StatusCode, String) {
    let response = router
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn a_router_answering_503_makes_the_pod_unready_and_200_makes_it_ready_within_two_seconds() {
    let fake = FakeRouter::answering(StatusCode::SERVICE_UNAVAILABLE, Duration::ZERO);
    let probes = probe_router(Some(serve(&fake).await));

    let (unready, body) = get_on(&probes, "/internal/ready").await;
    let (not_started, _body) = get_on(&probes, "/internal/startup").await;
    fake.answer(StatusCode::OK);
    let recovered = Instant::now();
    while get_on(&probes, "/internal/ready").await.0 != StatusCode::OK {
        assert!(
            recovered.elapsed() <= Duration::from_secs(2),
            "not ready within 2 s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (started, _body) = get_on(&probes, "/internal/startup").await;

    assert_eq!(unready, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        body.contains("the federation router is not ready"),
        "{body}"
    );
    assert_eq!(not_started, StatusCode::SERVICE_UNAVAILABLE);
    assert!(recovered.elapsed() <= Duration::from_secs(2));
    assert_eq!(started, StatusCode::OK);
}

#[tokio::test]
async fn a_router_slower_than_500_ms_is_unready_and_asked_at_most_once_per_second() {
    let fake = FakeRouter::answering(StatusCode::OK, Duration::from_secs(3));
    let probes = probe_router(Some(serve(&fake).await));

    let began = Instant::now();
    let (first, _body) = get_on(&probes, "/internal/ready").await;
    let first_took = began.elapsed();
    let hammers: Vec<_> = (0..16)
        .map(|_| {
            let probes = probes.clone();
            tokio::spawn(async move {
                let mut answers = Vec::new();
                while began.elapsed() < Duration::from_millis(3500) {
                    answers.push(get_on(&probes, "/internal/ready").await.0);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                answers
            })
        })
        .collect();
    let mut answers = Vec::new();
    for hammer in hammers {
        answers.extend(hammer.await.unwrap());
    }
    let elapsed = began.elapsed();

    assert_eq!(first, StatusCode::SERVICE_UNAVAILABLE);
    assert!(first_took < Duration::from_millis(900), "{first_took:?}");
    assert!(answers.len() > 100, "{}", answers.len());
    assert!(
        answers
            .iter()
            .all(|status| *status == StatusCode::SERVICE_UNAVAILABLE)
    );
    let allowed = usize::try_from(elapsed.as_secs()).unwrap() + 1;
    assert!(
        fake.calls() <= allowed,
        "{} calls in {elapsed:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn an_unready_router_never_fails_ping() {
    let fake = FakeRouter::answering(StatusCode::SERVICE_UNAVAILABLE, Duration::ZERO);
    let probes = probe_router(Some(serve(&fake).await));

    let (ready, _body) = get_on(&probes, "/internal/ready").await;
    let (ping, body) = get_on(&probes, "/ping").await;

    assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ping, StatusCode::OK);
    assert_eq!(body, "pong");
    assert_eq!(fake.calls(), 1, "only the readiness probe asked the router");
}

#[tokio::test]
async fn without_a_router_url_startup_and_ready_behave_as_before() {
    let probes = probe_router(None);

    let (startup, _body) = get_on(&probes, "/internal/startup").await;
    let (ready, _body) = get_on(&probes, "/internal/ready").await;

    assert_eq!(startup, StatusCode::OK);
    assert_eq!(ready, StatusCode::OK);
}
