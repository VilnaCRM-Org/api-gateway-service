//! Sync-Fence over real sockets (Story 13.4): the coordinator, the static and the Kubernetes pod
//! list and the long poll of the pods' internal listeners, against in-process gateways and a fake
//! Kubernetes API. The bounds are a few hundred milliseconds, so the `bounded` instant is measured
//! on the wall clock instead of paused time.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::Uri;
use axum::routing::get;
use axum::{Json, Router};
use iam_application::{
    PublishingUnitOfWork, RevokeSessionsCommand, RevokeSessionsCommandHandler,
    SetRolePermissionsCommand, SetRolePermissionsCommandHandler, SetRolePermissionsReads,
    SyncFenceCoordinator, SyncFencePorts, SyncFenceSettings, write_mode_request,
};
use iam_domain::{
    ActorRef, BootClock as _, ChangeId, EntityVersion, FenceOutcome, IamUnitOfWork,
    PermissionFlags, PermissionGrant, PermissionGrantSet, PermissionId, PermissionKey, PodLister,
    PolicyVersion, PropagationOutcome, RestPermission, RoleId, RoleKind, RoleName, RoleParts,
    SessionId,
};
use iam_infrastructure::{
    BufferedRejectedAttemptLog, HyperAppliedPoller, KubernetesPodLister, KubernetesSettings,
    LinuxBootClock, StaticPodLister,
};
use serde_json::{Value, json};
use shared_domain::{CommandHandler as _, Uuid, UuidGenerator as _};
use shared_infrastructure::clock::SystemClock;
use shared_infrastructure::id::UuidV7Generator;
use test_support::graphql_permission::FakeGraphQlPermissionRepository;
use test_support::propagation_store::FakePropagationStore;
use test_support::rest_permission::FakeRestPermissionRepository;
use test_support::role::FakeRoleRepository;
use test_support::token_lifetime_floor::FakeTokenLifetimeFloor;
use test_support::unit_of_work::FakeIamUnitOfWork;
use test_support::user_role::FakeUserRoleRepository;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// What a fake gateway pod saw and how it answers.
struct PodState {
    hits: AtomicUsize,
    highest: AtomicI64,
    paused: AtomicBool,
    bound_ms: u64,
}

impl PodState {
    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }
}

/// `GET /internal/policy/applied`: answers 200 with the bound of the pod, or never while paused.
async fn applied(
    State(pod): State<Arc<PodState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    pod.hits.fetch_add(1, Ordering::SeqCst);
    let at_least: i64 = query
        .get("atLeast")
        .and_then(|raw| raw.parse().ok())
        .unwrap();
    pod.highest.fetch_max(at_least, Ordering::SeqCst);
    if pod.paused.load(Ordering::SeqCst) {
        std::future::pending::<()>().await;
    }
    Json(json!({"version": at_least, "pod": "fake", "hardBoundMs": pod.bound_ms}))
}

/// A listener on a free loopback port, from the owner of the sockets of the integration tests.
fn bound() -> TcpListener {
    let listener = crate::support::silent_listener();
    listener.set_nonblocking(true).unwrap();
    TcpListener::from_std(listener).unwrap()
}

/// A gateway pod on a loopback port that reports `bound_ms` as its hard bound.
fn pod(bound_ms: u64) -> (SocketAddr, Arc<PodState>) {
    let state = Arc::new(PodState {
        hits: AtomicUsize::new(0),
        highest: AtomicI64::new(-1),
        paused: AtomicBool::new(false),
        bound_ms,
    });
    let app = Router::new()
        .route("/internal/policy/applied", get(applied))
        .with_state(Arc::clone(&state));
    let listener = bound();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (address, state)
}

fn static_pods(addresses: &[SocketAddr]) -> Arc<StaticPodLister> {
    let entries: Vec<String> = addresses
        .iter()
        .enumerate()
        .map(|(index, address)| format!("gateway-{index}={address}"))
        .collect();
    Arc::new(StaticPodLister::parse(&entries.join(",")).unwrap())
}

fn coordinator(
    pods: Arc<dyn PodLister>,
    hard_bound: Duration,
    margin: Duration,
) -> Arc<SyncFenceCoordinator> {
    Arc::new(SyncFenceCoordinator::new(
        SyncFencePorts {
            pods,
            poller: Arc::new(HyperAppliedPoller::new()),
            clock: Arc::new(LinuxBootClock),
        },
        SyncFenceSettings { hard_bound, margin },
    ))
}

fn version(value: i64) -> PolicyVersion {
    PolicyVersion::new(value).unwrap()
}

async fn fence(coordinator: &Arc<SyncFenceCoordinator>, value: i64) -> FenceOutcome {
    coordinator
        .fence(version(value), value, LinuxBootClock.now())
        .await
        .unwrap()
}

#[tokio::test]
async fn two_gateways_that_answer_complete_the_fence() {
    let (first, first_state) = pod(15_000);
    let (second, second_state) = pod(15_000);
    let coordinator = coordinator(
        static_pods(&[first, second]),
        Duration::from_secs(5),
        Duration::from_millis(500),
    );

    let outcome = fence(&coordinator, 4).await;

    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (2, 0));
    assert_eq!(first_state.hits(), 1);
    assert_eq!(second_state.hits(), 1);
}

#[tokio::test]
async fn twenty_concurrent_writes_share_one_long_poll_per_pod() {
    let (first, first_state) = pod(15_000);
    let (second, second_state) = pod(15_000);
    let coordinator = coordinator(
        static_pods(&[first, second]),
        Duration::from_secs(5),
        Duration::from_millis(500),
    );
    let mut writes = JoinSet::new();
    for number in 1..=20_i64 {
        let coordinator = Arc::clone(&coordinator);
        writes.spawn(async move { fence(&coordinator, number).await });
    }

    while let Some(outcome) = writes.join_next().await {
        let outcome = outcome.unwrap();
        assert_eq!((outcome.acknowledged(), outcome.timed_out()), (2, 0));
    }

    assert_eq!(first_state.hits(), 1);
    assert_eq!(second_state.hits(), 1);
    assert_eq!(first_state.highest.load(Ordering::SeqCst), 20);
    assert_eq!(second_state.highest.load(Ordering::SeqCst), 20);
}

#[tokio::test]
async fn a_paused_gateway_bounds_the_fence_at_the_hard_bound_plus_the_margin() {
    let (first, _first_state) = pod(300);
    let (second, second_state) = pod(300);
    second_state.pause();
    let coordinator = coordinator(
        static_pods(&[first, second]),
        Duration::from_millis(300),
        Duration::from_millis(100),
    );
    let started = Instant::now();

    let outcome = fence(&coordinator, 4).await;

    let elapsed = started.elapsed();
    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (1, 1));
    assert!(
        elapsed >= Duration::from_millis(400),
        "returned after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "returned after {elapsed:?}"
    );
}

#[tokio::test]
async fn the_highest_bound_a_gateway_reported_lengthens_the_wait() {
    let (slow, slow_state) = pod(700);
    let (quick, _quick_state) = pod(200);
    let coordinator = coordinator(
        static_pods(&[slow, quick]),
        Duration::from_millis(200),
        Duration::from_millis(50),
    );
    let first = fence(&coordinator, 4).await;
    assert_eq!(first.timed_out(), 0);
    slow_state.pause();
    let started = Instant::now();

    let outcome = fence(&coordinator, 5).await;

    let elapsed = started.elapsed();
    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (1, 1));
    assert!(
        elapsed >= Duration::from_millis(750),
        "returned after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "returned after {elapsed:?}"
    );
}

/// The queries the fake Kubernetes API received.
type Queries = Arc<Mutex<Vec<String>>>;

/// The pod list of a fake Kubernetes API: a Pending pod without a started container, a pod whose
/// gateway container terminated and a running pod at `port`.
async fn pod_list(State((queries, port)): State<(Queries, u16)>, uri: Uri) -> Json<Value> {
    queries
        .lock()
        .unwrap()
        .push(uri.query().unwrap_or_default().to_owned());
    Json(json!({
        "items": [
            {"metadata": {"name": "pending"}, "status": {"phase": "Pending"}},
            {"metadata": {"name": "terminated"}, "status": {
                "phase": "Running", "podIP": "127.0.0.1",
                "containerStatuses": [{"name": "gateway", "state": {"terminated": {"exitCode": 0}}}]
            }},
            {"metadata": {"name": "running"}, "status": {
                "phase": "Running", "podIP": "127.0.0.1",
                "containerStatuses": [{"name": "gateway", "state": {"running": {}}}]
            }}
        ],
        "port": port
    }))
}

#[tokio::test]
async fn only_the_running_pod_of_a_consistent_list_is_polled() {
    let (address, state) = pod(15_000);
    let queries: Queries = Arc::new(Mutex::new(Vec::new()));
    let api = Router::new()
        .route("/api/v1/namespaces/iam/pods", get(pod_list))
        .with_state((Arc::clone(&queries), address.port()));
    let listener = bound();
    let api_address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, api).await });
    let lister = KubernetesPodLister::new(
        &KubernetesSettings {
            api_base: format!("http://{api_address}"),
            token_file: None,
            ca_file: None,
            watch_timeout: Duration::from_secs(30),
        },
        "iam",
        "app.kubernetes.io/part-of=iam-gateway",
        address.port(),
    )
    .unwrap();
    let coordinator = coordinator(
        Arc::new(lister),
        Duration::from_secs(5),
        Duration::from_millis(500),
    );

    let outcome = fence(&coordinator, 4).await;

    assert_eq!((outcome.acknowledged(), outcome.timed_out()), (3, 0));
    assert_eq!(state.hits(), 1);
    let received = queries.lock().unwrap().clone();
    assert_eq!(
        received,
        ["labelSelector=app.kubernetes.io%2Fpart-of%3Diam-gateway"]
    );
}

const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";
const ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ad";

/// The unit of work of the writes with Sync-Fence over `coordinator`, as the production wiring
/// builds it: version 1 is published at offset 9, and the outcome of each write is recorded in the
/// returned store.
fn fencing(
    coordinator: Arc<SyncFenceCoordinator>,
) -> (Arc<dyn IamUnitOfWork>, Arc<FakePropagationStore>) {
    let store = Arc::new(FakePropagationStore::publishing(1, 9));
    let unit: Arc<dyn IamUnitOfWork> = Arc::new(
        PublishingUnitOfWork::new(
            Arc::new(FakeIamUnitOfWork::new()),
            Arc::<FakePropagationStore>::clone(&store),
            Arc::new(SystemClock),
            Duration::from_secs(5),
        )
        .with_sync_fence(coordinator, Arc::new(LinuxBootClock)),
    );
    (unit, store)
}

fn outcomes(store: &FakePropagationStore) -> Vec<PropagationOutcome> {
    store
        .recorded()
        .into_iter()
        .map(|(_change, outcome)| outcome)
        .collect()
}

#[tokio::test]
async fn revoking_sessions_without_a_modifier_is_bounded_when_one_gateway_is_paused() {
    let (first, _first_state) = pod(300);
    let (second, second_state) = pod(300);
    second_state.pause();
    let (unit, store) = fencing(coordinator(
        static_pods(&[first, second]),
        Duration::from_millis(300),
        Duration::from_millis(100),
    ));
    let user = Uuid::parse(USER).unwrap();
    let handler = RevokeSessionsCommandHandler::new(
        unit,
        Arc::new(FakeTokenLifetimeFloor::new()),
        Duration::from_mins(15),
        Arc::new(SystemClock),
        Arc::new(UuidV7Generator),
    );
    let command = RevokeSessionsCommand {
        change_id: ChangeId::from_uuid(UuidV7Generator.generate()),
        user_id: user,
        session_ids: vec![SessionId::new("sid-1").unwrap()],
        actor: ActorRef::User(user),
        idempotency: None,
    };
    let started = Instant::now();

    write_mode_request::scoped(handler.handle(command))
        .await
        .unwrap();

    let elapsed = started.elapsed();
    assert_eq!(
        outcomes(&store),
        [PropagationOutcome::Propagated {
            offset: 9,
            fence: FenceOutcome::new(1, 1)
        }]
    );
    assert!(
        elapsed >= Duration::from_millis(400),
        "returned after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "returned after {elapsed:?}"
    );
}

/// A handler over a role that holds `rest:orders:GET /orders`, a catalogue that holds that key
/// and `rest:billing:GET /invoices`, and `unit`.
fn replacement_handler(unit: Arc<dyn IamUnitOfWork>) -> SetRolePermissionsCommandHandler {
    let rest = FakeRestPermissionRepository::new();
    for (number, text) in [
        (1_u8, "rest:billing:GET /invoices"),
        (2, "rest:orders:GET /orders"),
    ] {
        let id = PermissionId::parse(&format!("0190f2a8-7b3c-7d4e-8f12-1234567890{number:02x}"))
            .unwrap();
        let key = PermissionKey::parse(text).unwrap();
        rest.insert(&RestPermission::create(id, key, PermissionFlags::NONE).unwrap())
            .unwrap();
    }
    let role = RoleParts {
        id: RoleId::parse(ROLE).unwrap(),
        name: RoleName::new("Billing".to_owned()).unwrap(),
        description: None,
        kind: RoleKind::Custom,
        grants: PermissionGrantSet::new([
            PermissionGrant::parse("rest:orders:GET /orders").unwrap()
        ])
        .unwrap(),
        version: EntityVersion::INITIAL,
        created_at: std::time::SystemTime::UNIX_EPOCH,
        updated_at: std::time::SystemTime::UNIX_EPOCH,
        deleted_at: None,
    };
    SetRolePermissionsCommandHandler::new(
        SetRolePermissionsReads {
            roles: Arc::new(FakeRoleRepository::holding(vec![role])),
            graphql_permissions: Arc::new(FakeGraphQlPermissionRepository::new()),
            rest_permissions: Arc::new(rest),
            rejected_attempts: Arc::new(BufferedRejectedAttemptLog::new()),
            user_roles: Arc::new(FakeUserRoleRepository::new()),
        },
        unit,
        Arc::new(SystemClock),
        Arc::new(UuidV7Generator),
    )
}

fn replacement(keys: &[&str]) -> SetRolePermissionsCommand {
    SetRolePermissionsCommand {
        change_id: ChangeId::from_uuid(UuidV7Generator.generate()),
        role_id: RoleId::parse(ROLE).unwrap(),
        actor: ActorRef::User(Uuid::parse(USER).unwrap()),
        expected: EntityVersion::INITIAL,
        keys: keys.iter().map(|key| (*key).to_owned()).collect(),
        idempotency: None,
    }
}

#[tokio::test]
async fn a_grant_replacement_that_removes_a_key_waits_for_both_gateways_without_a_modifier() {
    let (first, first_state) = pod(15_000);
    let (second, second_state) = pod(15_000);
    let (unit, store) = fencing(coordinator(
        static_pods(&[first, second]),
        Duration::from_secs(5),
        Duration::from_millis(500),
    ));

    write_mode_request::scoped(
        replacement_handler(unit).handle(replacement(&["rest:billing:GET /invoices"])),
    )
    .await
    .unwrap();

    assert_eq!(
        outcomes(&store),
        [PropagationOutcome::Propagated {
            offset: 9,
            fence: FenceOutcome::new(2, 0)
        }]
    );
    assert_eq!((first_state.hits(), second_state.hits()), (1, 1));
}

#[tokio::test]
async fn a_grant_replacement_that_only_adds_keys_runs_in_the_published_mode_without_a_modifier() {
    let (first, first_state) = pod(15_000);
    let (second, second_state) = pod(15_000);
    let (unit, store) = fencing(coordinator(
        static_pods(&[first, second]),
        Duration::from_secs(5),
        Duration::from_millis(500),
    ));

    write_mode_request::scoped(replacement_handler(unit).handle(replacement(&[
        "rest:orders:GET /orders",
        "rest:billing:GET /invoices",
    ])))
    .await
    .unwrap();

    assert_eq!(
        outcomes(&store),
        [PropagationOutcome::Published { offset: 9 }]
    );
    assert_eq!((first_state.hits(), second_state.hits()), (0, 0));
}

#[tokio::test]
async fn a_request_that_names_the_published_mode_overrides_the_revocation_default() {
    let (first, first_state) = pod(15_000);
    let (unit, store) = fencing(coordinator(
        static_pods(&[first]),
        Duration::from_secs(5),
        Duration::from_millis(500),
    ));

    write_mode_request::scoped(async {
        write_mode_request::record(Some(iam_domain::WriteMode::Published));
        replacement_handler(unit)
            .handle(replacement(&["rest:billing:GET /invoices"]))
            .await
    })
    .await
    .unwrap();

    assert_eq!(
        outcomes(&store),
        [PropagationOutcome::Published { offset: 9 }]
    );
    assert_eq!(first_state.hits(), 0);
}
