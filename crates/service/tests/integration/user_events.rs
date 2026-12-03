//! The consumer of the User service events end to end (Story 13.5, FR-18, NFR-19) against the
//! compose broker and a `PostgreSQL` database per test: a record of the topic is applied by the
//! production consumer and handler, the outbox relay publishes the revocation state, and two
//! in-process gateway pods that follow the policy topic refuse the revoked tokens with 401 through
//! the production pipeline.
//!
//! The manual-assignment fallback of the story (a second instance under the relay's advisory lock)
//! does not apply: capability 8 of ADR 0026 passed, so the consumer is a member of a consumer
//! group. A second member of the group is not tested for the same reason.

mod latency;
mod pod;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use clap::Parser as _;
use iam_application::{
    ApplyUserRevocationEventCommandHandler, ApplyUserRevocationPorts, ApplyUserRevocationSettings,
    RevocationFence, UserEventConsumer, UserEventConsumerPorts,
};
use iam_domain::{
    AccessToken, AccessTokenParts, RouteHost, SessionId, SubjectId, SubjectRef, TokenId,
    UserEventRecord, UserEventSource, UserEventSourceError,
};
use iam_infrastructure::{KrafkaPolicyLogProducer, RelayMode};
use krafka::{Kafka, Record};
use service::bootstrap::{
    Adapters, TaskMode, TaskStop, TaskSupervisor, UserEventAdapters, bootstrap_with_routes,
    register_iam_specs, singleton_set, start_tasks,
};
use service::cli::{Cli, Command};
use service::config::{Config, UserEventsSettings};
use shared_domain::{Clock as _, Uuid, UuidGenerator as _};
use shared_infrastructure::clock::SystemClock;
use shared_infrastructure::id::UuidV7Generator;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::watch;

use self::pod::{HOST, Pod};
use crate::gateway_bootstrap::{BOUND, create_topic};
use crate::support::{database_url, stack_variable};

/// The user of the events, and the bootstrapped administrator who passes the gateway.
const USER: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890ab";

/// The p99 target of NFR-19 from the acknowledgement of an event to its enforcement.
const NFR_19_TARGET: Duration = Duration::from_secs(1);

/// How long a test waits for the consumer, the relay and the pods together.
const SETTLE: Duration = Duration::from_secs(60);

/// The topics of one test.
#[derive(Debug, Clone)]
struct Topics {
    user: String,
    policy: String,
    events: String,
}

impl Topics {
    fn unique() -> Self {
        let id = UuidV7Generator.generate();
        Self {
            user: format!("iam-it-user-events-{id}"),
            policy: format!("iam-it-policy-{id}"),
            events: format!("iam-it-events-{id}"),
        }
    }
}

/// The configuration of the binary on the database of `pool`, with the topics of the test and the
/// consumer of the User service events when `consumer` is set.
async fn config(pool: &PgPool, topics: &Topics, consumer: bool) -> Config {
    let Command::Serve(args) = Cli::parse_from(["service", "serve"]).command else {
        panic!("`serve` arguments expected");
    };
    let mut config = Config::from_args(args).unwrap();
    config.database.url = database_url(pool).await;
    // `DATABASE_LISTEN_URL` falls back to `DATABASE_URL`, which `serve` read from the environment
    // before the URL of this test's database replaced it: without this line the relay listens on
    // another database, never hears the commits of the consumer and only polls (story 1.6 of #23).
    config.relay.listen_url.clone_from(&config.database.url);
    config.database.acquire_timeout = Duration::from_secs(30);
    config.kafka.policy_topic.clone_from(&topics.policy);
    config.kafka.events_topic.clone_from(&topics.events);
    config.user_events = consumer.then(|| UserEventsSettings {
        topic: topics.user.clone(),
        group: format!("iam-it-group-{}", UuidV7Generator.generate()),
        client_id: format!("iam-control-user-events-{}", UuidV7Generator.generate()),
    });
    config
}

async fn create_topics(topics: &Topics) {
    for (index, topic) in [&topics.user, &topics.policy, &topics.events]
        .into_iter()
        .enumerate()
    {
        let created = tokio::time::timeout(BOUND, create_topic(topic)).await;
        assert!(
            created.is_ok(),
            "topic {index} (user, policy, events) was not created in time"
        );
    }
}

/// The production wiring on `config`, whose relay publishes to the topics of the test without the
/// gates of the anti-entropy task, through a transactional producer of its own.
///
/// The production relay uses the transactional id `iam-relay`, which one relay of the fleet holds
/// at a time. Tests run in parallel, so with that id the relays of two tests fenced each other:
/// each new producer session of one test fenced the session of the other, whose next publication
/// failed and was sent again after a takeover, a few hundred milliseconds later (#23).
async fn wired(config: &Config) -> Adapters {
    let mut adapters = Adapters::connect(config).await.unwrap();
    if let Some(relay) = adapters.outbox_relay.as_mut() {
        relay.anti_entropy = None;
        relay.ports.inspector = Arc::new(FakeTopicInspector::passing());
        relay.ports.producer = Arc::new(
            KrafkaPolicyLogProducer::new(
                &config.kafka,
                RelayMode::Transactional {
                    transaction_timeout: config.relay.transaction_timeout,
                },
            )
            .with_transactional_id(format!("iam-it-relay-{}", UuidV7Generator.generate())),
        );
    }
    adapters
}

/// Who consumes the topic of the User service in a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Consumer {
    /// The production tasks of `service serve`, which include the consumer.
    Production,
    /// The relay only: the test starts the consumers itself.
    Manual,
}

/// What the tests share: the tasks of the service over the database and the topics of the test.
struct Rig {
    pool: PgPool,
    config: Config,
    adapters: Adapters,
    topics: Topics,
    stop: watch::Sender<bool>,
    tasks: TaskSupervisor,
}

/// The production tasks of `service serve`, or only its outbox relay.
fn tasks_of(
    adapters: &Adapters,
    consumer: Consumer,
    stopping: watch::Receiver<bool>,
) -> TaskSupervisor {
    if consumer == Consumer::Production {
        return start_tasks(adapters, TaskMode::Serve, stopping);
    }
    let mut tasks = start_tasks(adapters, TaskMode::Test, stopping);
    let relay = singleton_set(adapters)
        .into_iter()
        .filter(|singleton| singleton.name() == "outbox-relay")
        .collect();
    tasks.spawn_singletons(relay);
    tasks
}

impl Rig {
    /// Seeds the first administrator, the IAM routes and the specifications of IAM, and returns
    /// the rig once the relay has published them.
    async fn start(pool: &PgPool, consumer: Consumer) -> Self {
        Self::start_with(pool, consumer, |_config| {}).await
    }

    /// [`Rig::start`] on the configuration that `adjust` changed, such as a shorter lifetime of
    /// the connections of the pool.
    async fn start_with(
        pool: &PgPool,
        consumer: Consumer,
        adjust: impl FnOnce(&mut Config),
    ) -> Self {
        let topics = Topics::unique();
        create_topics(&topics).await;
        let mut config = config(pool, &topics, true).await;
        adjust(&mut config);
        let adapters = wired(&config).await;
        let (stop, stopping) = watch::channel(false);
        let tasks = tasks_of(&adapters, consumer, stopping);
        register_iam_specs(&adapters).await.unwrap();
        let subject = SubjectRef::user(Uuid::parse(USER).unwrap());
        bootstrap_with_routes(&adapters, subject, Some(RouteHost::new(HOST).unwrap()))
            .await
            .unwrap();
        let rig = Self {
            pool: pool.clone(),
            config,
            adapters,
            topics,
            stop,
            tasks,
        };
        rig.published().await;
        rig
    }

    /// Waits until the relay has published every row of the outbox.
    async fn published(&self) {
        let settled = tokio::time::timeout(SETTLE, async {
            while self
                .count("SELECT count(*) FROM iam_outbox WHERE published_at IS NULL")
                .await
                > 0
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(settled.is_ok(), "the relay left outbox rows unpublished");
    }

    async fn count(&self, statement: &'static str) -> i64 {
        sqlx::query_scalar(statement)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// The policy version of the database.
    async fn version(&self) -> i64 {
        sqlx::query_scalar("SELECT version FROM iam_policy_epoch WHERE id = 1")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Waits until `statement` counts at least `expected` rows, within [`SETTLE`].
    async fn reaches(&self, statement: &'static str, expected: i64) {
        let settled = tokio::time::timeout(SETTLE, async {
            while self.count(statement).await < expected {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(settled.is_ok(), "{statement} did not reach {expected}");
    }

    /// Produces `values` to the topic of the User service and returns when the broker has
    /// acknowledged the last one.
    async fn produce(&self, values: &[String]) -> tokio::time::Instant {
        let kafka = Kafka::builder(stack_variable("KAFKA_BOOTSTRAP_SERVERS"))
            .client_id("iam-user-events-it-producer")
            .connect()
            .await
            .unwrap();
        let producer = kafka.producer().build().await.unwrap();
        for value in values {
            let _metadata = producer
                .send(Record::new(self.topics.user.clone(), value.clone()))
                .await
                .unwrap();
        }
        producer.flush().await.unwrap();
        let acknowledged = tokio::time::Instant::now();
        drop(producer);
        acknowledged
    }

    /// The neutral envelope of an event of `event_type` that happened at `occurred_at`, whose
    /// instant the database writes as RFC 3339 in UTC.
    async fn envelope(&self, event_type: &str, occurred_at: SystemTime, data: &str) -> String {
        let stamp: String = sqlx::query_scalar(
            "SELECT to_char($1::timestamptz AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
        )
        .bind(OffsetDateTime::from(occurred_at))
        .fetch_one(&self.pool)
        .await
        .unwrap();
        format!(
            r#"{{"id":"{}","type":"{event_type}","occurredAt":"{stamp}","data":{data}}}"#,
            UuidV7Generator.generate()
        )
    }

    async fn stop(self) {
        self.stop.send_replace(true);
        assert_eq!(self.tasks.stop(BOUND).await, TaskStop::Drained);
    }
}

/// The time of the event: now, in whole seconds, as the Clock port reads it.
fn event_time() -> SystemTime {
    let now = SystemClock.now();
    let whole = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(whole))
        .unwrap()
}

/// A token of the user in `session`, issued `issued` seconds after `base` (negative: before).
fn token(session: &str, base: SystemTime, issued: i64) -> AccessToken {
    let issued_at = if issued >= 0 {
        base.checked_add(Duration::from_secs(issued.unsigned_abs()))
    } else {
        base.checked_sub(Duration::from_secs(issued.unsigned_abs()))
    }
    .unwrap();
    AccessToken::new(AccessTokenParts {
        subject: SubjectId::User(Uuid::parse(USER).unwrap()),
        session: Some(SessionId::new(session).unwrap()),
        token_id: TokenId::new(&format!("token-{session}")).unwrap(),
        roles: vec!["ROLE_USER".to_owned()],
        issued_at,
        expires_at: base.checked_add(Duration::from_mins(15)).unwrap(),
    })
}

/// The credential that stands for the token of `session`.
fn credential(session: &str) -> String {
    format!("{session}.token.value")
}

/// Waits until every pod answers `expected` to the credential, within [`SETTLE`], and returns how
/// long that took from `since`.
async fn enforced(
    pods: &[Pod],
    credential: &str,
    expected: StatusCode,
    since: tokio::time::Instant,
) -> Duration {
    let settled = tokio::time::timeout(SETTLE, async {
        loop {
            let mut statuses = Vec::new();
            for pod in pods {
                statuses.push(pod.status_of(credential).await);
            }
            if statuses.iter().all(|status| *status == expected) {
                return since.elapsed();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    settled.unwrap_or_else(|_elapsed| panic!("the pods never answered {expected}"))
}

/// Starts two pods on the policy topic that serve the version the database holds now.
async fn two_pods(rig: &Rig, tokens: &[(String, AccessToken)]) -> [Pod; 2] {
    let version = rig.version().await;
    [
        Pod::start(&rig.topics.policy, version, tokens).await,
        Pod::start(&rig.topics.policy, version, tokens).await,
    ]
}

async fn stop_pods(pods: [Pod; 2]) {
    for pod in pods {
        pod.stop().await;
    }
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_revoked_session_is_refused_with_401_by_two_gateways_and_the_time_is_printed(
    pool: PgPool,
) {
    let rig = Rig::start(&pool, Consumer::Production).await;
    let base = event_time();
    let tokens = [
        (credential("s1"), token("s1", base, -60)),
        (credential("s2"), token("s2", base, -60)),
    ];
    let pods = two_pods(&rig, &tokens).await;
    let _took = enforced(
        &pods,
        &credential("s1"),
        StatusCode::OK,
        tokio::time::Instant::now(),
    )
    .await;
    let data = format!(r#"{{"userId":"{USER}","sessionId":"s1"}}"#);

    let event = rig.envelope("user.session.revoked", base, &data).await;
    let acknowledged = rig.produce(&[event]).await;
    let took = enforced(
        &pods,
        &credential("s1"),
        StatusCode::UNAUTHORIZED,
        acknowledged,
    )
    .await;

    eprintln!(
        "NFR-19 compose-host measurement: acknowledgement to 401 on both gateways {took:?}; target {NFR_19_TARGET:?} (printed, not a gate)"
    );
    assert_eq!(pods[0].status_of(&credential("s2")).await, StatusCode::OK);
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_revoked_sessions WHERE session_id = 's1' AND source = 'user-service' AND revoked_by = 'system:user-service'")
            .await,
        1
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_outbox WHERE event_type = 'iam.session.revoked'")
            .await,
        1
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_security_audit_events WHERE actor = 'system:user-service' AND outcome = 'committed'")
            .await,
        1
    );
    stop_pods(pods).await;
    rig.stop().await;
}

/// The cut-off that `event_type` sets: the tokens issued up to the event time plus the skew are
/// refused with 401 by both pods, and a token issued after that is not refused as revoked: it
/// answers `later`.
async fn cut_off_refuses_the_tokens_within_the_skew(
    pool: PgPool,
    event_type: &str,
    later: StatusCode,
) {
    let rig = Rig::start(&pool, Consumer::Production).await;
    let occurred_at = event_time();
    let tokens = [
        (credential("older"), token("older", occurred_at, -100)),
        (credential("near"), token("near", occurred_at, 10)),
        (credential("later"), token("later", occurred_at, 31)),
    ];
    let pods = two_pods(&rig, &tokens).await;
    let data = format!(r#"{{"userId":"{USER}"}}"#);

    let event = rig.envelope(event_type, occurred_at, &data).await;
    let acknowledged = rig.produce(&[event]).await;

    for refused in ["older", "near"] {
        enforced(
            &pods,
            &credential(refused),
            StatusCode::UNAUTHORIZED,
            acknowledged,
        )
        .await;
    }
    assert_eq!(pods[0].status_of(&credential("later")).await, later);
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_user_token_validity WHERE source = 'user-service'")
            .await,
        1
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_outbox WHERE event_type = 'iam.user_tokens.cut_off'")
            .await,
        1
    );
    stop_pods(pods).await;
    rig.stop().await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn all_sessions_revoked_cuts_the_user_off_with_the_skew(pool: PgPool) {
    Box::pin(cut_off_refuses_the_tokens_within_the_skew(
        pool,
        "user.all_sessions_revoked",
        StatusCode::OK,
    ))
    .await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_theft_detected_cuts_the_user_off_with_the_skew(pool: PgPool) {
    Box::pin(cut_off_refuses_the_tokens_within_the_skew(
        pool,
        "user.refresh_token_theft_detected",
        StatusCode::OK,
    ))
    .await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_deleted_user_is_cut_off_with_the_skew(pool: PgPool) {
    // A deleted user also loses every assignment, so the token past the cut-off is authenticated
    // and then refused as 403 by the decision.
    Box::pin(cut_off_refuses_the_tokens_within_the_skew(
        pool,
        "user.deleted",
        StatusCode::FORBIDDEN,
    ))
    .await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_deleted_user_loses_every_assignment_with_the_user_service_as_the_actor(pool: PgPool) {
    let rig = Rig::start(&pool, Consumer::Production).await;
    let active = "SELECT count(*) FROM iam_user_roles WHERE subject_id = '0190f2a8-7b3c-7d4e-8f10-1234567890ab' AND revoked_at IS NULL";
    assert_eq!(rig.count(active).await, 1);
    let data = format!(r#"{{"userId":"{USER}"}}"#);

    let event = rig.envelope("user.deleted", event_time(), &data).await;
    let _acknowledged = rig.produce(&[event]).await;
    rig.reaches(
        "SELECT count(*) FROM iam_outbox WHERE event_type = 'iam.user_role.revoked'",
        1,
    )
    .await;

    assert_eq!(rig.count(active).await, 0);
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_security_audit_events WHERE actor = 'system:user-service' AND action LIKE 'user_role.%'")
            .await,
        1
    );
    rig.stop().await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn no_consumer_is_started_without_the_topic(pool: PgPool) {
    let topics = Topics::unique();
    let with_topic = wired(&config(&pool, &topics, true).await).await;
    let without_topic = wired(&config(&pool, &topics, false).await).await;
    let (stop, stopping) = watch::channel(false);

    let with = start_tasks(&with_topic, TaskMode::Serve, stopping.clone());
    let without = start_tasks(&without_topic, TaskMode::Serve, stopping);

    assert!(with_topic.user_events.is_some());
    assert!(without_topic.user_events.is_none());
    assert_eq!(with.len(), without.len().checked_add(1).unwrap());
    stop.send_replace(true);
    assert_eq!(with.stop(BOUND).await, TaskStop::Drained);
    assert_eq!(without.stop(BOUND).await, TaskStop::Drained);
}

/// A source that reads like `inner` and forgets every commit, as a consumer that stopped between
/// the `PostgreSQL` commit and the offset commit does.
#[derive(Debug)]
struct ForgetsCommits {
    inner: Arc<dyn UserEventSource>,
}

#[async_trait::async_trait]
impl UserEventSource for ForgetsCommits {
    async fn poll(&self) -> Result<Vec<UserEventRecord>, UserEventSourceError> {
        self.inner.poll().await
    }

    async fn commit(&self) -> Result<(), UserEventSourceError> {
        Ok(())
    }

    async fn close(&self) {
        self.inner.close().await;
    }
}

/// The consumer of the production wiring over `source`, stopped through the returned sender.
fn spawn_consumer(
    adapters: &Adapters,
    source: Arc<dyn UserEventSource>,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let settings = adapters.user_events.as_ref().unwrap().settings;
    spawn_consumer_with(adapters, source, settings)
}

/// Like [`spawn_consumer`], with the pauses of `settings`.
fn spawn_consumer_with(
    adapters: &Adapters,
    source: Arc<dyn UserEventSource>,
    settings: iam_application::UserEventConsumerSettings,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let events = adapters.user_events.as_ref().unwrap();
    let propagation = adapters.propagation.as_ref().unwrap();
    let handler = ApplyUserRevocationEventCommandHandler::new(
        ApplyUserRevocationPorts {
            unit_of_work: Arc::clone(&adapters.unit_of_work),
            floor: Arc::clone(&adapters.token_lifetime_floor),
            user_roles: Arc::clone(&adapters.user_roles),
            roles: Arc::clone(&adapters.roles),
            clock: Arc::clone(&adapters.clock),
            uuid_generator: Arc::clone(&adapters.uuid_generator),
        },
        ApplyUserRevocationSettings {
            configured_lifetime: adapters.max_token_lifetime,
            clock_skew: events.clock_skew,
        },
    );
    let consumer = UserEventConsumer::new(
        UserEventConsumerPorts {
            source,
            applier: Arc::new(handler),
            revocations: Arc::clone(&adapters.revocations),
            propagation: Arc::clone(&propagation.store),
            fence: Some(RevocationFence {
                coordinator: Arc::clone(&propagation.coordinator),
                boot_clock: Arc::clone(&propagation.boot_clock),
            }),
            clock: Arc::clone(&adapters.clock),
            uuid_generator: Arc::clone(&adapters.uuid_generator),
            lag: events.lag.clone(),
        },
        settings,
    );
    let (stop, stopping) = watch::channel(false);
    (stop, tokio::spawn(consumer.run(stopping)))
}

/// A source of the consumer group of the rig, over the topic of the test.
fn source_of(rig: &Rig) -> Arc<dyn UserEventSource> {
    UserEventAdapters::connect(&rig.config).unwrap().source
}

/// The event that revokes `session` of the user, as of now.
async fn revoked(rig: &Rig, session: &str) -> String {
    let data = format!(r#"{{"userId":"{USER}","sessionId":"{session}"}}"#);
    rig.envelope("user.session.revoked", event_time(), &data)
        .await
}

const APPLIED: &str = "SELECT count(*) FROM iam_inbound_events WHERE outcome = 'applied'";

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_restart_between_the_database_commit_and_the_offset_commit_applies_nothing_twice(
    pool: PgPool,
) {
    let rig = Rig::start(&pool, Consumer::Manual).await;
    let first = ForgetsCommits {
        inner: source_of(&rig),
    };
    let (stop_first, first_task) = spawn_consumer(&rig.adapters, Arc::new(first));
    let _acknowledged = rig.produce(&[revoked(&rig, "s1").await]).await;
    rig.reaches(APPLIED, 1).await;
    stop_first.send_replace(true);
    first_task.await.unwrap();

    let (stop_second, second_task) = spawn_consumer(&rig.adapters, source_of(&rig));
    let _acknowledged = rig.produce(&[revoked(&rig, "s2").await]).await;
    rig.reaches(APPLIED, 2).await;
    stop_second.send_replace(true);
    second_task.await.unwrap();

    assert_eq!(
        rig.count("SELECT count(*) FROM iam_revoked_sessions").await,
        2
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_outbox WHERE event_type = 'iam.session.revoked'")
            .await,
        2
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_security_audit_events WHERE actor = 'system:user-service' AND outcome = 'committed'")
            .await,
        2
    );
    rig.stop().await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn two_deletions_of_one_user_in_one_poll_both_apply_without_a_retry_pause(pool: PgPool) {
    let rig = Rig::start(&pool, Consumer::Manual).await;
    let data = format!(r#"{{"userId":"{USER}"}}"#);
    let first = rig.envelope("user.deleted", event_time(), &data).await;
    let second = rig.envelope("user.deleted", event_time(), &data).await;
    let _acknowledged = rig.produce(&[first, second]).await;
    // A pause longer than the test waits: an error that is retried would leave the second event
    // unapplied until SETTLE has passed.
    let mut settings = rig.adapters.user_events.as_ref().unwrap().settings;
    settings.retry_delay = Duration::from_hours(1);

    let (stop, task) = spawn_consumer_with(&rig.adapters, source_of(&rig), settings);
    rig.reaches(APPLIED, 2).await;
    stop.send_replace(true);
    task.await.unwrap();

    assert_eq!(
        rig.count("SELECT count(*) FROM iam_inbound_events WHERE outcome = 'dead_letter'")
            .await,
        0
    );
    rig.stop().await;
}

/// The events of the same-user burst: two full batches of the consumer.
const SAME_USER_BURST: usize = 100;

/// The most transactions that the same-user burst may take.
const SAME_USER_TRANSACTIONS: i64 = 3;

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_burst_of_session_events_about_one_user_commits_in_a_few_transactions_in_event_order(
    pool: PgPool,
) {
    let rig = Rig::start(&pool, Consumer::Manual).await;
    let sessions: Vec<String> = (0..SAME_USER_BURST)
        .map(|index| format!("same-user-{index:03}"))
        .collect();
    let mut events = Vec::new();
    for session in &sessions {
        events.push(revoked(&rig, session).await);
    }
    // Every event is on the topic before the consumer polls, so the batches are bound by the
    // planner and not by how fast the producer appends.
    let _acknowledged = rig.produce(&events).await;

    let (stop, task) = spawn_consumer(&rig.adapters, source_of(&rig));
    let expected = i64::try_from(SAME_USER_BURST).unwrap();
    rig.reaches(APPLIED, expected).await;
    stop.send_replace(true);
    task.await.unwrap();

    // The changes of a batch share the instant of their transaction.
    let transactions = rig
        .count(
            "SELECT count(DISTINCT processed_at) FROM iam_inbound_events WHERE outcome = 'applied'",
        )
        .await;
    assert!(
        (1..=SAME_USER_TRANSACTIONS).contains(&transactions),
        "{transactions} transactions"
    );
    let out_of_order = rig
        .count(
            "SELECT count(*) FROM (SELECT processed_at, lag(processed_at) OVER (ORDER BY \"offset\") AS before \
             FROM iam_inbound_events WHERE outcome = 'applied') AS ordered WHERE processed_at < before",
        )
        .await;
    assert_eq!(out_of_order, 0);
    let announced: Vec<String> = sqlx::query_scalar(
        "SELECT revoked.session_id FROM iam_outbox AS outbox \
         JOIN iam_revoked_sessions AS revoked ON outbox.aggregate_id = revoked.id::text \
         WHERE outbox.event_type = 'iam.session.revoked' ORDER BY outbox.policy_version",
    )
    .fetch_all(&rig.pool)
    .await
    .unwrap();
    assert_eq!(announced, sessions);
    rig.stop().await;
}
