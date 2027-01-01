use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use async_trait::async_trait;
use iam_application::{
    AccessLogCounters, AccessLogReceiver, AccessRecordBuilder, AccessRecorder, FreshnessState,
    RateLimitGate, RateLimitPorts, RateStoreBounds, RequestAuthorizer, access_log_channel,
};
use iam_domain::freshness::proof::FreshnessProof;
use iam_domain::{
    AccessDecision, AssignmentScope, AssignmentState, CatalogueEntryState, CompiledRoleSet,
    EnforcementMode, GrantStatus, PermissionGrant, RateDecision, RateDecisionRule, RateKey,
    RateKeyKind, RateLimitStore, RateLimitStoreError, RatePolicyId, Rng, RoleId, RouteFlag,
    RouteFlags, SampleRate, ServiceName, SubjectRef, UpstreamState,
};
use iam_domain::{
    AccessToken, AccessTokenParts, AccessTokenVerifier, BootClock as _, BootInstant, FreshnessRule,
    PolicyView, RevocationView, RouteId, SessionId, SubjectId, TokenId, TokenIdentity, TokenMemo,
    TokenRejection, TokenRepository, UpstreamName,
};
use iam_infrastructure::{
    CachingTokenRepository, MokaTokenMemo, SnapshotRevocationView, TokenMemoSettings,
};
use rstest::rstest;
use shared_domain::CommandBus;
use shared_domain::{Clock, Uuid};
use shared_infrastructure::clock::SystemClock;
use test_support::access_token::DEVELOPMENT_PUBLIC_KEYS_FILE;
use test_support::access_token::FakeAccessTokenVerifier;
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::gateway_snapshot::{CountingPolicyView, GatewaySnapshot};
use test_support::id::SequenceUuidGenerator;
use test_support::local_rate_limiter::FakeLocalRateLimiter;
use test_support::log::LogRecorder;
use test_support::rate_policy::rate_policy_state;
use test_support::ready_peers::FakeReadyPeers;
use test_support::request_digester::FakeRequestDigester;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream;
use tokio_tungstenite::tungstenite::error::CapacityError;

use super::super::{PipelineAccessLog, UnauditedCommands, UnreachableUpstreams, from_config};
use super::*;
use crate::bootstrap::gateway::edge::{Edge, EdgeLimits};
use crate::bootstrap::gateway::streams::StreamSettings;
use crate::cli::GatewayArgs;
use crate::config::GatewayConfig;

#[test]
fn a_revoked_connection_is_closed_with_4403_and_any_other_reason_keeps_its_code() {
    assert_eq!(close_code(CloseReason::Revoked), 4403);
    assert_eq!(close_code(CloseReason::TokenExpired), 1008);
    assert_eq!(close_code(CloseReason::Fenced), 1013);
    assert_eq!(close_code(CloseReason::Idle), 1001);
    assert_eq!(close_code(CloseReason::GoingAway), 1001);
}

#[test]
fn a_closed_or_broken_connection_leaves_nobody_to_tell() {
    assert_eq!(read_failure(&WsError::ConnectionClosed), Ending::Gone);
    assert_eq!(read_failure(&WsError::AlreadyClosed), Ending::Gone);
    assert_eq!(
        read_failure(&WsError::Io(std::io::Error::other("reset"))),
        Ending::Gone
    );
}

#[test]
fn a_frame_that_is_too_large_or_cannot_be_decoded_closes_with_4400() {
    let too_large = WsError::Capacity(CapacityError::MessageTooLong {
        size: 70 * 1024,
        max_size: 64 * 1024,
    });

    assert_eq!(
        read_failure(&too_large),
        Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message")
    );
    assert_eq!(
        read_failure(&WsError::AttackAttempt),
        Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message")
    );
}

#[test]
fn an_unknown_subprotocol_is_a_400_before_the_upgrade() {
    assert!(matches!(
        refused(Unacceptable::Subprotocol),
        Refusal::BadRequest(detail) if detail.contains("graphql-transport-ws")
    ));
    assert!(matches!(
        refused(Unacceptable::Handshake("no key")),
        Refusal::BadRequest("no key")
    ));
}

#[test]
fn the_default_settings_wait_five_seconds_for_connection_init() {
    assert_eq!(
        graphql_ws::SocketSettings::default().init_timeout,
        Duration::from_secs(5)
    );
}

#[test]
fn an_unavailable_pod_or_upstream_is_told_to_try_again_later() {
    assert_eq!(UNAVAILABLE, Ending::Close(1013, "try again later"));
}

const HOST: &str = "api.example.test";
const USER: &str = "3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a";

fn config() -> GatewayConfig {
    let mut args = GatewayArgs::default();
    args.service.app_env = Some("test".to_owned());
    args.service.tokens.public_keys_file = Some(DEVELOPMENT_PUBLIC_KEYS_FILE.to_owned());
    args.service.kafka.bootstrap_servers = Some("localhost:9092".to_owned());
    args.service.kafka.security_protocol = Some("PLAINTEXT".to_owned());
    GatewayConfig::from_args(&args).unwrap()
}

fn freshness() -> Arc<FreshnessState> {
    let clock = Arc::new(FakeBootClock::starting_at(BootInstant::from_elapsed(
        Duration::from_secs(100),
    )));
    let state = FreshnessState::new(
        FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
        Arc::<FakeBootClock>::clone(&clock),
    );
    state.attach(
        FreshnessProof {
            taken_at: clock.now(),
            watermark: 1,
        },
        iam_domain::PolicyVersion::new(1).unwrap(),
    );
    Arc::new(state)
}

fn pipeline_over(view: Arc<dyn PolicyView>) -> Pipeline {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    from_config(
        &config(),
        view,
        freshness(),
        &clock,
        Arc::new(UnreachableUpstreams),
    )
    .unwrap()
}

fn with_streams(pipeline: Pipeline) -> Pipeline {
    pipeline.with_streams(Streams::new(
        StreamSettings {
            idle_timeout: Duration::from_mins(5),
            per_subject: 4,
        },
        Arc::new(SystemClock),
    ))
}

fn serving_view() -> Arc<dyn PolicyView> {
    Arc::new(CountingPolicyView::serving(GatewaySnapshot::at(
        iam_domain::PolicyVersion::new(1).unwrap(),
    )))
}

fn session(pipeline: Pipeline, path: &str) -> Session {
    let (parts, ()) = Request::get(path)
        .header("host", HOST)
        .body(())
        .unwrap()
        .into_parts();
    Session {
        subscriptions: SubscriptionAuthorizer::new(Arc::clone(&pipeline.authorizer)),
        pipeline,
        parts,
        host: HOST.to_owned(),
        protocol: Protocol::Transport,
    }
}

fn access_token() -> AccessToken {
    let at = |seconds: u64| {
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(seconds))
            .unwrap()
    };
    AccessToken::new(AccessTokenParts {
        subject: SubjectId::User(Uuid::parse(USER).unwrap()),
        session: Some(SessionId::new("session-1").unwrap()),
        token_id: TokenId::new("jti-1").unwrap(),
        roles: vec!["ROLE_USER".to_owned()],
        issued_at: at(1_799_999_940),
        expires_at: at(1_800_000_900),
    })
}

fn principal() -> Principal {
    Principal::from(TokenIdentity::from(&access_token()))
}

fn admission() -> Admission {
    Admission {
        principal: principal(),
        token: Sensitive::new("token".to_owned()),
        target: UpstreamTarget::new(
            UpstreamName::new("orders").unwrap(),
            RouteId::from_uuid(Uuid::parse("00000000-0000-0000-0000-000000000001").unwrap()),
        ),
        forward_credentials: false,
        version: 1,
        record: StreamRecord {
            subject: None,
            session: None,
            required_keys: Vec::new(),
            scope: "global".to_owned(),
            token_expires_at: None,
            assignment_expires_at: None,
            version: 1,
            route: None,
            service: None,
        },
        grant: Grant {
            principal: None,
            host: HOST.to_owned(),
            method: HttpMethod::Get,
            path: "/graphql".to_owned(),
            operation: None,
        },
    }
}

fn operation() -> GraphQlOperation {
    GraphQlOperation {
        document: "subscription { orderUpdated }".to_owned(),
        operation_name: None,
    }
}

#[tokio::test]
async fn a_pipeline_without_streams_cannot_decide_an_operation() {
    let session = session(pipeline_over(serving_view()), "/graphql");

    let decided = session.decide(&admission(), operation()).await;

    assert_eq!(decided.err(), Some(Declined::Reply(CANNOT_DECIDE)));
}

#[tokio::test]
async fn a_gateway_without_a_snapshot_cannot_decide_an_operation() {
    let view: Arc<dyn PolicyView> = Arc::new(CountingPolicyView::empty());
    let session = session(with_streams(pipeline_over(view)), "/graphql");

    let decided = session.decide(&admission(), operation()).await;

    assert_eq!(decided.err(), Some(Declined::Reply(CANNOT_DECIDE)));
}

#[tokio::test]
async fn an_operation_on_a_path_that_breaks_the_path_rule_is_not_permitted() {
    let session = session(with_streams(pipeline_over(serving_view())), "/api/%zz");

    let decided = session.decide(&admission(), operation()).await;

    assert_eq!(decided.err(), Some(Declined::Reply(NOT_PERMITTED)));
}

#[tokio::test]
async fn an_operation_on_a_route_the_snapshot_no_longer_holds_is_not_permitted() {
    let session = session(with_streams(pipeline_over(serving_view())), "/graphql");

    let decided = session.decide(&admission(), operation()).await;

    assert_eq!(decided.err(), Some(Declined::Reply(NOT_PERMITTED)));
}

#[tokio::test]
async fn a_session_whose_upgrade_never_completes_is_logged_and_ends() {
    let session = session(with_streams(pipeline_over(serving_view())), "/graphql");
    let (log, _guard) = LogRecorder::install();

    session
        .run(hyper::upgrade::on(Request::new(Body::empty())))
        .await;

    assert_eq!(
        log.entries(),
        [
            "WARN the connection of a client did not upgrade operation=connection.upgrade \
             dependency=client error.kind=connection_lost error=no upgrade available"
        ]
    );
}

#[tokio::test]
async fn a_request_that_cannot_be_upgraded_is_answered_400() {
    let pipeline = with_streams(pipeline_over(serving_view()));
    let request = Request::get("/graphql")
        .header("host", HOST)
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", format!("{}==", "A".repeat(22)))
        .header("sec-websocket-protocol", "graphql-transport-ws")
        .body(())
        .unwrap();
    let handshake = graphql_ws::accept(request.headers()).unwrap();
    let (parts, ()) = request.into_parts();

    let response = open(&pipeline, parts, &handshake);

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

const ROLE: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890cd";
const ROUTE_KEY: &str = "rest:users:GET /graphql";
const OPERATION_KEY: &str = "gql:users:Subscription.orderUpdated";

#[derive(Debug)]
struct ZeroRng;

impl Rng for ZeroRng {
    fn next_u64(&self) -> u64 {
        0
    }
}

/// A store that admits the first request of every key and rejects the rest.
#[derive(Debug, Default)]
struct OncePerKey {
    seen: Mutex<HashMap<String, u32>>,
}

#[async_trait]
impl RateLimitStore for OncePerKey {
    async fn check(
        &self,
        _policy_id: &RatePolicyId,
        key: &RateKey,
        _rule: &RateDecisionRule,
    ) -> Result<RateDecision, RateLimitStoreError> {
        let count = *self
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.key_hash().to_owned())
            .and_modify(|seen| *seen = seen.saturating_add(1))
            .or_insert(1);
        Ok(if count == 1 {
            RateDecision::Admit
        } else {
            RateDecision::Reject {
                retry_after: Duration::from_secs(1),
            }
        })
    }
}

fn policy_id() -> RatePolicyId {
    RatePolicyId::from_uuid(Uuid::parse("00000000-0000-7000-8000-000000000001").unwrap())
}

/// A view with one GraphQL route flagged `streaming` that the user of [`principal`] holds the keys
/// of when `held`, and that counts requests by subject when `limited`.
fn socket_view((held, limited): (bool, bool)) -> (Arc<dyn PolicyView>, RouteState) {
    let mut rng = TestRng::from_env();
    let users = UpstreamState::of(upstream(&mut rng, "users", "users").parts());
    let mut draft = route_draft(HOST, "/graphql", &[HttpMethod::Get], "users", users.id);
    draft.flags = RouteFlags::default()
        .with(RouteFlag::Graphql, true)
        .with(RouteFlag::Streaming, true);
    draft.enforcement = EnforcementMode::Enforce;
    if limited {
        draft.rate_policies = vec![policy_id()];
    }
    let state = RouteState::of(route(&mut rng, &draft).parts());
    let role = RoleId::parse(ROLE).unwrap();
    let granted = CompiledRoleSet::compile(
        [ROUTE_KEY, OPERATION_KEY]
            .map(|key| (PermissionGrant::parse(key).unwrap(), GrantStatus::Active)),
    );
    let assignments = if held {
        vec![AssignmentState {
            role,
            scope: AssignmentScope::Global,
            expires_at_micros: None,
        }]
    } else {
        Vec::new()
    };
    let mut snapshot = GatewaySnapshot::at(iam_domain::PolicyVersion::new(1).unwrap())
        .with_upstream(users)
        .with_route(state.clone())
        .with_catalogue(
            ServiceName::new("users").unwrap(),
            vec![
                CatalogueEntryState::untyped(ROUTE_KEY.to_owned(), [false, false]),
                CatalogueEntryState {
                    key: OPERATION_KEY.to_owned(),
                    sensitive: false,
                    audit_always: false,
                    return_type: Some("String".to_owned()),
                    possible_types: Vec::new(),
                },
            ],
        )
        .with_assignments(SubjectRef::user(Uuid::parse(USER).unwrap()), assignments)
        .with_role_set(role, granted);
    if limited {
        snapshot = snapshot.with_rate_policy(rate_policy_state(
            policy_id(),
            RateKeyKind::Subject,
            1,
            60,
            0,
        ));
    }
    (Arc::new(CountingPolicyView::serving(snapshot)), state)
}

fn rate_gate() -> RateLimitGate {
    RateLimitGate::new(
        RateLimitPorts {
            store: Arc::new(OncePerKey::default()),
            local: Arc::new(FakeLocalRateLimiter::new()),
            digester: Arc::new(FakeRequestDigester),
            clock: Arc::new(FakeBootClock::new()),
            peers: Arc::new(FakeReadyPeers::new(1)),
        },
        RateStoreBounds {
            store_timeout: Duration::from_millis(20),
            breaker_open_duration: Duration::from_secs(5),
        },
    )
}

/// A session over `view` whose pipeline writes access records to the returned receiver.
fn logged_session(view: Arc<dyn PolicyView>, limited: bool) -> (Session, AccessLogReceiver) {
    let (channel, receiver) = access_log_channel(8, Arc::new(AccessLogCounters::new()));
    let recorder = AccessRecorder::new(
        AccessRecordBuilder::new(Arc::new(ZeroRng), SampleRate::ALL),
        channel,
    );
    let log = PipelineAccessLog::new(
        Arc::new(recorder),
        Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );
    let mut pipeline = with_streams(pipeline_over(view)).with_access_log(Arc::new(log));
    if limited {
        pipeline = pipeline.with_rate_limits(Arc::new(rate_gate()));
    }
    (session(pipeline, "/graphql"), receiver)
}

const GOOD: &str = "good-token";
const INVALID: &str = "bad-token";

/// A session over `view` whose tokens are checked by a table (`GOOD` proves the user of
/// [`principal`], `INVALID` is refused) and whose pipeline writes access records.
fn authenticating_session(view: Arc<dyn PolicyView>) -> (Session, AccessLogReceiver) {
    let (channel, receiver) = access_log_channel(8, Arc::new(AccessLogCounters::new()));
    let recorder = AccessRecorder::new(
        AccessRecordBuilder::new(Arc::new(ZeroRng), SampleRate::ALL),
        channel,
    );
    let log = PipelineAccessLog::new(
        Arc::new(recorder),
        Arc::new(FixedClock::at(SystemTime::UNIX_EPOCH)),
        Arc::new(SequenceUuidGenerator::starting_at(1)),
    );
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::at(
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_hours(500_000))
            .unwrap(),
    ));
    let verifier: Arc<dyn AccessTokenVerifier> = Arc::new(
        FakeAccessTokenVerifier::new()
            .accepting(GOOD, access_token())
            .rejecting(INVALID, TokenRejection::Invalid),
    );
    let memo: Arc<dyn TokenMemo> = Arc::new(MokaTokenMemo::new(
        TokenMemoSettings {
            capacity: 100,
            max_ttl: Duration::from_mins(5),
        },
        Arc::clone(&clock),
    ));
    let revocations: Arc<dyn RevocationView> =
        Arc::new(SnapshotRevocationView::new(Arc::clone(&view)));
    let tokens = Arc::new(CachingTokenRepository::new(verifier, memo, revocations));
    let token_port: Arc<dyn TokenRepository> = Arc::<CachingTokenRepository>::clone(&tokens);
    let commands: Arc<dyn CommandBus> = Arc::new(UnauditedCommands);
    let authorizer = RequestAuthorizer::new(
        token_port,
        clock,
        Arc::new(SequenceUuidGenerator::starting_at(100)),
        commands,
    );
    let pipeline = Pipeline::new(
        view,
        freshness(),
        tokens,
        Arc::new(authorizer),
        Arc::new(UnreachableUpstreams),
    )
    .with_access_log(Arc::new(log));
    (session(with_streams(pipeline), "/graphql"), receiver)
}

#[rstest]
#[case::blank(None)]
#[case::blank_bearer(Some("Bearer "))]
#[case::invalid(Some(INVALID))]
#[tokio::test]
async fn a_credential_that_proves_nobody_closes_4401_and_writes_one_deny_record(
    #[case] init_authorization: Option<&str>,
) {
    let (view, _route) = socket_view((true, false));
    let (session, records) = authenticating_session(view);

    let admitted = session.admit(init_authorization).await;

    assert_eq!(
        admitted.err(),
        Some(Ending::Close(CLOSE_UNAUTHORIZED, "unauthorized"))
    );
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Deny);
    assert_eq!(record.status, 401);
    assert_eq!(record.method, "GET");
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn a_route_the_fresh_snapshot_does_not_hold_closes_4403_and_writes_one_deny_record() {
    let (session, records) = authenticating_session(serving_view());

    let admitted = session.admit(Some(GOOD)).await;

    assert_eq!(
        admitted.err(),
        Some(Ending::Close(CLOSE_FORBIDDEN, "forbidden"))
    );
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Deny);
    assert_eq!(record.status, 404);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn an_allowed_connection_writes_one_allow_record_and_no_refusal_record() {
    let (view, _route) = socket_view((true, false));
    let (session, records) = authenticating_session(view);

    let admitted = session.admit(Some(GOOD)).await;

    assert!(admitted.is_ok());
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Allow);
    assert_eq!(record.status, 101);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn an_allowed_connection_is_registered_with_its_key_and_ends_at_the_lifetime_cap() {
    let (view, _route) = socket_view((true, false));
    let (mut session, _records) = authenticating_session(view);
    let cap = Duration::from_mins(10);
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap();
    session.pipeline = session.pipeline.with_streams(Streams::bounded(
        StreamSettings {
            idle_timeout: Duration::from_mins(5),
            per_subject: 4,
        },
        cap,
        Arc::new(FixedClock::at(now)),
    ));

    let record = session.admit(Some(GOOD)).await.unwrap().record;

    assert_eq!(record.required_keys, [ROUTE_KEY]);
    assert_eq!(
        record.token_expires_at,
        now.checked_add(cap),
        "the token lives longer"
    );
}

async fn decide_connection(
    session: &Session,
    principal: &Principal,
) -> Result<Option<String>, Ending> {
    let snapshot = session.pipeline.view.current().unwrap();
    let path = session.path().unwrap();
    let route = route_for_host(&snapshot, HOST, HttpMethod::Get, &path).unwrap();
    session
        .decide_connection(
            session.began(),
            Observed::default(),
            (&snapshot, route, &path),
            principal,
        )
        .await
}

#[tokio::test]
async fn the_route_decision_of_an_allowed_connection_writes_one_allow_record() {
    let (view, _route) = socket_view((true, false));
    let (session, records) = logged_session(view, false);

    let decided = decide_connection(&session, &principal()).await;

    assert_eq!(decided, Ok(Some(ROUTE_KEY.to_owned())));
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Allow);
    assert_eq!(record.status, 101);
    assert_eq!(record.method, "GET");
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn the_route_decision_of_a_denied_connection_writes_one_deny_record() {
    let (view, _route) = socket_view((false, false));
    let (session, records) = logged_session(view, false);

    let decided = decide_connection(&session, &principal()).await;

    assert_eq!(decided, Err(Ending::Close(CLOSE_FORBIDDEN, "forbidden")));
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Deny);
    assert_eq!(record.status, 403);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn an_allowed_and_a_denied_operation_each_write_one_record() {
    let (view, _route) = socket_view((true, false));
    let (session, records) = logged_session(view, false);

    let allowed = session.decide(&admission(), operation()).await;
    let denied = session
        .decide(
            &admission(),
            GraphQlOperation {
                document: "subscription { paymentUpdated }".to_owned(),
                operation_name: None,
            },
        )
        .await;

    assert_eq!(allowed.unwrap().0.required_keys, [OPERATION_KEY]);
    assert_eq!(denied.err(), Some(Declined::Reply(NOT_PERMITTED)));
    let first = records.try_next().unwrap().record;
    assert_eq!(first.decision, AccessDecision::Allow);
    assert_eq!(first.status, 200);
    let second = records.try_next().unwrap().record;
    assert_eq!(second.decision, AccessDecision::Deny);
    assert_eq!(second.status, 403);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn a_subject_over_its_rate_limit_is_closed_with_4429_when_it_connects() {
    let (view, _route) = socket_view((true, true));
    let (session, records) = logged_session(view, true);

    let first = decide_connection(&session, &principal()).await;
    let second = decide_connection(&session, &principal()).await;

    assert!(first.is_ok());
    assert_eq!(second, Err(RATE_LIMITED_CLOSE));
    assert_eq!(records.try_next().unwrap().record.status, 101);
    let refused = records.try_next().unwrap().record;
    assert_eq!(refused.decision, AccessDecision::Deny);
    assert_eq!(refused.status, 429);
}

#[tokio::test]
async fn a_subject_over_its_rate_limit_is_closed_with_4429_when_it_starts_an_operation() {
    let (view, _route) = socket_view((true, true));
    let (session, records) = logged_session(view, true);

    let first = session.decide(&admission(), operation()).await;
    let second = session.decide(&admission(), operation()).await;

    assert!(first.is_ok());
    assert_eq!(second.err(), Some(Declined::Close(RATE_LIMITED_CLOSE)));
    assert_eq!(records.try_next().unwrap().record.status, 200);
    assert_eq!(records.try_next().unwrap().record.status, 429);
}

#[test]
fn a_reply_decline_answers_the_id_and_a_close_decline_ends_the_socket() {
    let answer = Declined::Reply(NOT_PERMITTED).answer(Protocol::Transport, "7");
    let ended = Declined::Close(RATE_LIMITED_CLOSE).answer(Protocol::Transport, "7");

    let text = answer.unwrap().into_text().unwrap();
    assert!(text.as_str().contains("\"id\":\"7\""));
    assert!(text.as_str().contains("FORBIDDEN"));
    assert_eq!(ended.err(), Some(RATE_LIMITED_CLOSE));
}

#[test]
fn a_refusal_of_the_route_decision_ends_the_socket_by_its_kind() {
    let forbidden = iam_domain::DecisionReason::PermissionMissing;

    assert_eq!(
        ending_of(Refusal::Forbidden(forbidden)),
        Ending::Close(CLOSE_FORBIDDEN, "forbidden")
    );
    assert_eq!(ending_of(Refusal::RateLimited(1)), RATE_LIMITED_CLOSE);
    assert_eq!(ending_of(Refusal::Stale), UNAVAILABLE);
    assert_eq!(
        ending_of(Refusal::ConnectionLimit),
        Ending::Close(CLOSE_TOO_MANY, "too many connections")
    );
    assert_eq!(
        ending_of(Refusal::MalformedPath),
        Ending::Close(CLOSE_FORBIDDEN, "forbidden")
    );
    assert_eq!(
        ending_of(Refusal::TrustedDocumentRequired),
        Ending::Close(CLOSE_FORBIDDEN, "forbidden")
    );
    for refused in [Refusal::TestToken, Refusal::SyntheticTenant] {
        assert_eq!(
            ending_of(refused),
            Ending::Close(CLOSE_FORBIDDEN, "forbidden")
        );
    }
    assert_eq!(ending_of(Refusal::PersistedQueryNotFound), UNAVAILABLE);
}

#[test]
fn a_refused_connection_ends_by_the_refusal_before_the_route_decision() {
    let (view, _route) = socket_view((true, false));
    let session = session(with_streams(pipeline_over(view)), "/graphql");
    let ending = |refusal| session.refuse(None, Observed::default(), refusal);

    assert_eq!(
        ending(Refusal::Unauthorized),
        Ending::Close(CLOSE_UNAUTHORIZED, "unauthorized")
    );
    assert_eq!(
        ending(Refusal::NoRoute),
        Ending::Close(CLOSE_FORBIDDEN, "forbidden")
    );
    assert_eq!(ending(Refusal::Stale), UNAVAILABLE);
}

#[tokio::test]
async fn a_pipeline_without_an_access_log_decides_without_a_record() {
    let (view, _route) = socket_view((true, false));
    let session = session(with_streams(pipeline_over(view)), "/graphql");

    let decided = session.decide(&admission(), operation()).await;

    assert!(decided.is_ok());
}

#[tokio::test]
async fn a_pod_without_a_snapshot_closes_1013_and_writes_one_deny_record() {
    let view: Arc<dyn PolicyView> = Arc::new(CountingPolicyView::empty());
    let (session, records) = authenticating_session(view);

    let admitted = session.admit(Some(GOOD)).await;

    assert_eq!(admitted.err(), Some(UNAVAILABLE));
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Error);
    assert_eq!(record.status, 503);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn a_subject_at_its_connection_limit_closes_4429_and_writes_one_deny_record() {
    let (view, _route) = socket_view((true, false));
    let (mut session, records) = authenticating_session(view);
    let edge = Edge::new(
        EdgeLimits {
            connections_per_subject: 1,
            ..EdgeLimits::default()
        },
        false,
        None,
    );
    let holder = edge.claims();
    assert!(holder.claim(&principal().subject().to_string()));
    session.parts.extensions.insert(edge.claims());

    let admitted = session.admit(Some(GOOD)).await;

    assert_eq!(
        admitted.err(),
        Some(Ending::Close(CLOSE_TOO_MANY, "too many connections"))
    );
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Deny);
    assert_eq!(record.status, 429);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn a_malformed_path_closes_4403_and_writes_one_deny_record() {
    let (view, _route) = socket_view((true, false));
    let (mut session, records) = authenticating_session(view);
    session.parts.uri = "/graphql/%2e%2e/x".parse().unwrap();

    let admitted = session.admit(Some(GOOD)).await;

    assert_eq!(
        admitted.err(),
        Some(Ending::Close(CLOSE_FORBIDDEN, "forbidden"))
    );
    let record = records.try_next().unwrap().record;
    assert_eq!(record.decision, AccessDecision::Deny);
    assert_eq!(record.status, 400);
    assert!(records.try_next().is_none());
}

#[tokio::test]
async fn an_operation_that_cannot_be_decided_now_is_answered_cannot_decide() {
    let (view, _route) = socket_view((true, false));
    let (session, _records) = authenticating_session(view);

    let decided = session.decide(&admission(), operation()).await;

    assert_eq!(decided.err(), Some(Declined::Reply(CANNOT_DECIDE)));
}

/// The clock stands still: the budget starts anew every second, so on a slow machine the operations
/// of a running clock never pass it.
#[tokio::test(start_paused = true)]
async fn an_operation_over_the_parse_budget_is_answered_rate_limited() {
    let (view, _route) = socket_view((true, false));
    let (session, _records) = logged_session(view, false);
    let padding = " ".repeat(32 * 1024);

    let mut declined = None;
    for number in 0..256 {
        let document = format!("subscription {{ orderUpdated }} # {number}{padding}");
        let operation = GraphQlOperation {
            document,
            operation_name: None,
        };
        declined = session.decide(&admission(), operation).await.err();
        if declined.is_some() {
            break;
        }
    }

    assert_eq!(
        declined,
        Some(Declined::Reply((
            CODE_RATE_LIMITED,
            "Too many operations were parsed."
        )))
    );
}

#[tokio::test]
async fn the_upstream_request_carries_the_client_address_only_when_the_handshake_has_one() {
    let mut with_address = session(pipeline_over(serving_view()), "/graphql");
    let without = session(pipeline_over(serving_view()), "/graphql");
    let address = ClientAddress::from(std::net::SocketAddr::from(([203, 0, 113, 9], 50_000)));
    with_address.parts.extensions.insert(address);

    let (slot, _tunnel) = tunnel();
    let carried = with_address.upstream_request(&admission(), slot).unwrap();
    let (slot, _tunnel) = tunnel();
    let bare = without.upstream_request(&admission(), slot).unwrap();

    assert!(carried.extensions().get::<ClientAddress>().is_some());
    assert!(bare.extensions().get::<ClientAddress>().is_none());
}

#[tokio::test]
async fn a_message_that_the_upstream_cannot_take_is_logged_and_the_client_may_try_again() {
    let (recorder, _guard) = LogRecorder::install();
    let mut gone = Box::pin(futures_util::sink::unfold(
        (),
        async |(), _message: Message| Err::<(), _>(WsError::ConnectionClosed),
    ));

    let pushed = push(&mut gone, Message::Text("{}".into())).await;

    assert_eq!(pushed, Err(UNAVAILABLE));
    let lines = recorder.lines();
    assert_eq!(lines[0].level, tracing::Level::WARN);
    assert_eq!(lines[0].field("operation"), Some("subscription.send"));
    assert_eq!(lines[0].field("error.kind"), Some("connection_lost"));
}
