//! The latency of NFR-19 on the compose stack: the time from the broker's acknowledgement of a
//! revocation event of the User service to the moment every in-process gateway pod refuses the
//! revoked token with 401, through the production consumer, outbox relay and policy tail.
//!
//! Two shapes are measured, one event at a time and a burst of events produced back to back, and
//! each prints the p50, the p99 and the maximum. The p99 of each must stay below the 1 s of
//! NFR-19, which leaves the compose stack a wide margin (the stages add up to a few hundred
//! milliseconds, see `docs/operations.md`), so a loaded CI host does not flake it. The consumer
//! applies a polled batch in one transaction, so the burst is larger than the 25 events per second
//! that a commit per event could not sustain. The nearest-rank p99 of the [`PACED`] samples is the
//! sample at rank 99 of 100, which is not the maximum; the p99 of the [`BURST`] samples is the
//! maximum, so the burst assertion bounds the slowest event of the burst.
//!
//! The test runs on one thread, which carries the consumer, the relay and the tails of the pods.
//! The watcher of the burst asks the pods in a tight loop, so it runs on a thread of its own, as
//! the pods run in processes of their own beside `iam-control`: on the thread of the test it took
//! most of the time of the consumer it measures (story 1.6 of #23).

use std::panic::resume_unwind;
use std::thread;
use std::time::Duration;

use axum::http::StatusCode;
use krafka::{Kafka, Record};
use service::bootstrap::gateway::apply_thread::RECLAIM_INTERVAL;
use service::config::DEFAULT_KAFKA_FETCH_MAX_WAIT;
use shared_domain::Clock as _;
use shared_infrastructure::clock::SystemClock;
use sqlx::PgPool;
use sqlx::types::time::OffsetDateTime;
use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::pod::Probe;
use super::{
    APPLIED, Consumer, NFR_19_TARGET, Pod, Rig, SETTLE, credential, enforced, event_time, revoked,
    stop_pods, token, two_pods,
};
use crate::support::stack_variable;

/// The events produced one at a time: enough that the nearest-rank p99 is not the maximum.
const PACED: usize = 100;

/// The p99 budget that this test asserts, tighter than the 1 s requirement of NFR-19: the
/// highest p99 of five runs at commit `baa0ac7` was 156 ms and 332 ms in the coverage build,
/// and 750 ms leaves more than twice the latter (story 3.2 of #23).
const NFR_19_TEST_BUDGET: Duration = Duration::from_millis(750);

/// The events of the burst, produced back to back, all about one user. A commit per event (10 to
/// 25 ms each on the compose stack, up to 70 ms under load) could not follow about 25 events per
/// second; the consumer applies the events of a poll in one transaction, the session events of one
/// user included, so a burst of two full batches ends inside the budget.
const BURST: usize = 100;

/// How often the watcher asks the pods.
const WATCH_STEP: Duration = Duration::from_millis(2);

/// The nearest-rank percentile `percent` of `samples`.
fn percentile(samples: &[Duration], percent: usize) -> Duration {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let rank = sorted.len().saturating_mul(percent).div_ceil(100).max(1);
    sorted
        .get(rank.saturating_sub(1))
        .copied()
        .unwrap_or(Duration::ZERO)
}

/// Prints and returns the p99 of `samples`.
fn report(shape: &str, samples: &[Duration]) -> Duration {
    let p50 = percentile(samples, 50);
    let p99 = percentile(samples, 99);
    let max = samples.iter().max().copied().unwrap_or(Duration::ZERO);
    eprintln!(
        "NFR-19 compose measurement ({shape}, {} events): acknowledgement to 401 on every pod p50 {p50:?}, p99 {p99:?}, max {max:?}; target p99 {NFR_19_TARGET:?}, test budget {NFR_19_TEST_BUDGET:?}",
        samples.len()
    );
    p99
}

/// The sessions `prefix0` to `prefix{count-1}`.
fn sessions(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{prefix}{index}")).collect()
}

/// Produces each of `values` and returns the instant of every broker acknowledgement.
async fn produce_acknowledged(rig: &Rig, values: &[String]) -> Vec<Instant> {
    let kafka = Kafka::builder(stack_variable("KAFKA_BOOTSTRAP_SERVERS"))
        .client_id("iam-user-events-latency-producer")
        .connect()
        .await
        .unwrap();
    let producer = kafka.producer().build().await.unwrap();
    let mut acknowledged = Vec::new();
    for value in values {
        let _metadata = producer
            .send(Record::new(rig.topics.user.clone(), value.clone()))
            .await
            .unwrap();
        acknowledged.push(Instant::now());
    }
    drop(producer);
    acknowledged
}

/// Whether every pod refuses the credential of `session`.
async fn refused_by_all(pods: &[Probe], session: &str) -> bool {
    for pod in pods {
        if pod.status_of(&credential(session)).await != StatusCode::UNAUTHORIZED {
            return false;
        }
    }
    true
}

/// How many of the leading `sessions` every pod refuses, found by a binary search: the pods apply
/// the policy versions in log order, and the consumer applies the events in log order, so a pod
/// that refuses a session refuses every session before it. A watcher that asked every pod about
/// every session would take longer for one pass than the latency it measures.
async fn refused_prefix(pods: &[Probe], sessions: &[String]) -> usize {
    let (mut refused, mut unknown) = (0, sessions.len());
    while refused < unknown {
        let middle = refused.saturating_add(unknown).saturating_add(1) / 2;
        let probe = &sessions[middle.saturating_sub(1)];
        if refused_by_all(pods, probe).await {
            refused = middle;
        } else {
            unknown = middle.saturating_sub(1);
        }
    }
    refused
}

/// The instant at which every pod first refused each of `sessions`, in order, watched from a
/// thread and a runtime of its own. A panic of the watcher is raised again here.
async fn watch_enforcement(pods: &[Pod], sessions: &[String]) -> Vec<Instant> {
    let probes: Vec<Probe> = pods.iter().map(Pod::probe).collect();
    let sessions = sessions.to_vec();
    let (sender, receiver) = oneshot::channel();
    let watcher = thread::spawn(move || {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let seen = runtime.block_on(watch_probes(&probes, &sessions));
        sender.send(seen).unwrap();
    });
    let seen = receiver.await;
    if let Err(panic) = watcher.join() {
        resume_unwind(panic);
    }
    seen.unwrap()
}

/// The instant at which every pod first refused each of `sessions`, in order. A pass that finds
/// several sessions refused stamps them with the instant it found them, which is at most one
/// search after the moment they were refused.
async fn watch_probes(pods: &[Probe], sessions: &[String]) -> Vec<Instant> {
    let mut seen: Vec<Instant> = Vec::with_capacity(sessions.len());
    let settled = tokio::time::timeout(SETTLE, async {
        while seen.len() < sessions.len() {
            let waiting = sessions.get(seen.len()..).unwrap_or_default();
            let refused = refused_prefix(pods, waiting).await;
            let found = Instant::now();
            seen.extend(std::iter::repeat_n(found, refused));
            if refused == 0 {
                tokio::time::sleep(WATCH_STEP).await;
            }
        }
    })
    .await;
    assert!(settled.is_ok(), "the pods did not refuse every session");
    seen
}

/// The tokens of `sessions`, issued a minute before the events.
fn tokens_of(sessions: &[String]) -> Vec<(String, iam_domain::AccessToken)> {
    let base = event_time();
    sessions
        .iter()
        .map(|session| (credential(session), token(session, base, -60)))
        .collect()
}

/// Every event was applied once: one inbound record, one revoked session and one outbox row each,
/// and nothing was dead-lettered.
async fn assert_applied_once(rig: &Rig, events: i64) {
    rig.reaches(APPLIED, events).await;
    assert_eq!(rig.count(APPLIED).await, events);
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_revoked_sessions WHERE source = 'user-service'")
            .await,
        events
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_outbox WHERE event_type = 'iam.session.revoked'")
            .await,
        events
    );
    assert_eq!(
        rig.count("SELECT count(*) FROM iam_inbound_events WHERE outcome = 'dead_letter'")
            .await,
        0
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_p99_from_acknowledgement_to_enforcement_stays_below_one_second(pool: PgPool) {
    let rig = Rig::start(&pool, Consumer::Production).await;
    let paced = sessions("paced", PACED);
    let burst = sessions("burst", BURST);
    let all: Vec<String> = paced.iter().chain(&burst).cloned().collect();
    let pods = two_pods(&rig, &tokens_of(&all)).await;
    for session in &all {
        let ready = enforced(&pods, &credential(session), StatusCode::OK, Instant::now()).await;
        assert!(ready < SETTLE);
    }

    let mut one_by_one = Vec::new();
    for session in &paced {
        let event = revoked(&rig, session).await;
        let acknowledged = produce_acknowledged(&rig, &[event]).await;
        let first = acknowledged.first().copied().unwrap();
        one_by_one
            .push(enforced(&pods, &credential(session), StatusCode::UNAUTHORIZED, first).await);
    }

    let mut events = Vec::new();
    for session in &burst {
        events.push(revoked(&rig, session).await);
    }
    let (acknowledged, enforced_at) = tokio::join!(
        produce_acknowledged(&rig, &events),
        watch_enforcement(&pods, &burst)
    );
    let bursty: Vec<Duration> = acknowledged
        .iter()
        .zip(&enforced_at)
        .map(|(ack, seen)| seen.saturating_duration_since(*ack))
        .collect();

    let paced_p99 = report("one event at a time", &one_by_one);
    let burst_p99 = report("burst", &bursty);
    assert_applied_once(&rig, i64::try_from(all.len()).unwrap()).await;
    assert!(paced_p99 < NFR_19_TEST_BUDGET, "paced p99 {paced_p99:?}");
    assert!(burst_p99 < NFR_19_TEST_BUDGET, "burst p99 {burst_p99:?}");
    stop_pods(pods).await;
    rig.stop().await;
}

/// The lifetime of a pool connection in the idle shape. Production keeps a connection for
/// `POOL_MAX_LIFETIME` (30 minutes), far too long for the suite, so the idle shape shortens it
/// through the settings of the pool and ages every idle connection of the application pool out
/// several times during the idle, as 30 minutes of quiet do in production.
const IDLE_POOL_LIFETIME: Duration = Duration::from_secs(1);

/// How long the idle shape leaves the pipeline without a record: more than three
/// [`IDLE_POOL_LIFETIME`]s, so every connection that was open when the idle began has reached its
/// lifetime and been retired, at a return to the pool or by the reaper of the pool, which runs once
/// per lifetime, and many times the relay's
/// `POLL_INTERVAL` plus the tail's `KAFKA_FETCH_MAX_WAIT`, so every stage has gone back to
/// waiting (story 1.5 of #23).
const IDLE: Duration = Duration::from_secs(4);

/// The warm revocations measured right before the idle; their median is the warm latency that the
/// revocation after the idle is compared with, so one slow or fast sample does not decide it.
const WARM_SAMPLES: usize = 5;

/// The idle trials: each leaves the pipeline without a record for [`IDLE`], so the connections of
/// the pool age out again, and ends with one revocation. Their median is the latency after the idle
/// that FR-9 bounds, so one trial that a loaded runner delays does not decide it.
const IDLE_TRIALS: usize = 3;

/// The sessions of the idle shape: one that primes the pipeline, the [`WARM_SAMPLES`] measured
/// right before the first idle and one revoked after each of the [`IDLE_TRIALS`].
const IDLE_SESSIONS: usize = 1 + WARM_SAMPLES + IDLE_TRIALS;

/// How much the expiry of idle connections may add to the latency of the first revocation after
/// the idle, against the warm latency: FR-9 allows at most 100 ms.
const FR_9_IDLE_EXPIRY_BUDGET: Duration = Duration::from_millis(100);

/// The time from the broker's acknowledgement of the revocation of `session` to the moment every
/// pod refuses its token.
async fn revocation_latency(rig: &Rig, pods: &[Pod], session: &str) -> Duration {
    let event = revoked(rig, session).await;
    let acknowledged = produce_acknowledged(rig, &[event]).await;
    let first = acknowledged.first().copied().unwrap();
    enforced(pods, &credential(session), StatusCode::UNAUTHORIZED, first).await
}

/// The stages of one revocation, on the clocks of the service and of the database: from the
/// broker's acknowledgement to the consumer's apply, from there to the relay's mark of the outbox
/// row, from there to the 401 on every pod, and the server processes started while it ran (each
/// a connection that some pool opened).
struct Stages {
    applied: i128,
    published: i128,
    enforced: i128,
    opened: Vec<String>,
}

impl Stages {
    /// The stages of the revocation whose acknowledgement was at `acknowledged` and whose 401 on
    /// every pod was seen at `enforced`; `since` is the time of the database before it was produced.
    async fn of(
        rig: &Rig,
        since: OffsetDateTime,
        acknowledged: OffsetDateTime,
        enforced: OffsetDateTime,
    ) -> Self {
        let applied: OffsetDateTime =
            sqlx::query_scalar("SELECT max(processed_at) FROM iam_inbound_events")
                .fetch_one(&rig.pool)
                .await
                .unwrap();
        let published: Option<OffsetDateTime> = sqlx::query_scalar(
            "SELECT published_at FROM iam_outbox WHERE event_type = 'iam.session.revoked' \
             ORDER BY position DESC LIMIT 1",
        )
        .fetch_one(&rig.pool)
        .await
        .unwrap();
        let started: Vec<(OffsetDateTime, Option<String>)> = sqlx::query_as(
            "SELECT backend_start, left(query, 40) FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
             AND backend_start > $1 ORDER BY backend_start",
        )
        .bind(since)
        .fetch_all(&rig.pool)
        .await
        .unwrap();
        let millis = |from: OffsetDateTime, to: OffsetDateTime| {
            to.unix_timestamp_nanos()
                .saturating_sub(from.unix_timestamp_nanos())
                .checked_div(1_000_000)
                .unwrap_or_default()
        };
        let published = published.unwrap_or(enforced);
        Self {
            applied: millis(acknowledged, applied),
            published: millis(applied, published),
            enforced: millis(published, enforced),
            opened: started
                .iter()
                .map(|(start, query)| {
                    format!(
                        "{} ms after the acknowledgement (last query {query:?})",
                        millis(acknowledged, *start)
                    )
                })
                .collect(),
        }
    }
}

/// [`revocation_latency`] with the [`Stages`] of the revocation.
async fn revocation_with_stages(rig: &Rig, pods: &[Pod], session: &str) -> (Duration, Stages) {
    let event = revoked(rig, session).await;
    let since = database_now(rig).await;
    let acknowledged = produce_acknowledged(rig, &[event]).await;
    let acknowledged_at = OffsetDateTime::from(SystemClock.now());
    let first = acknowledged.first().copied().unwrap();
    let latency = enforced(pods, &credential(session), StatusCode::UNAUTHORIZED, first).await;
    let enforced_at = OffsetDateTime::from(SystemClock.now());
    let stages = Stages::of(rig, since, acknowledged_at, enforced_at).await;
    (latency, stages)
}

/// The current time of the database.
async fn database_now(rig: &Rig) -> OffsetDateTime {
    sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&rig.pool)
        .await
        .unwrap()
}

/// How many connections to the database of the test, other than the one that asks, were opened
/// after `since`.
async fn connections_opened_since(rig: &Rig, since: OffsetDateTime) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid() AND backend_start > $1",
    )
    .bind(since)
    .fetch_one(&rig.pool)
    .await
    .unwrap()
}

/// One idle trial: the pipeline stays without a record for [`IDLE`], connections of the pool must
/// have been replaced during it, and the revocation of `session` that follows must reach every pod
/// below [`NFR_19_TEST_BUDGET`]. Prints the latency, what it adds to `warmed`, the stages of the
/// revocation and the connections opened while it ran, and returns the latency.
async fn idle_trial(
    rig: &Rig,
    pods: &[Pod],
    session: &str,
    trial: usize,
    warmed: Duration,
) -> Duration {
    let idle_began = database_now(rig).await;
    tokio::time::sleep(IDLE).await;
    let replaced = connections_opened_since(rig, idle_began).await;
    assert!(
        replaced > 0,
        "idle trial {trial}: no connection of the pool reached its lifetime during the idle"
    );
    let (latency, stages) = revocation_with_stages(rig, pods, session).await;
    eprintln!(
        "NFR-19 compose measurement (idle trial {trial} of {IDLE_TRIALS}, after {IDLE:?} idle, pool lifetime {IDLE_POOL_LIFETIME:?}, {replaced} connections replaced, 1 event): acknowledgement to 401 on every pod {latency:?}, warm median {warmed:?} of {WARM_SAMPLES}, added by the idle {:?}; test budget {NFR_19_TEST_BUDGET:?}",
        latency.saturating_sub(warmed)
    );
    eprintln!(
        "NFR-19 compose stages (idle trial {trial}, after {IDLE:?} idle): acknowledgement to apply {} ms, apply to the relay's mark {} ms, mark to 401 on every pod {} ms; connections opened while it ran: {:?}",
        stages.applied, stages.published, stages.enforced, stages.opened
    );
    assert!(
        latency < NFR_19_TEST_BUDGET,
        "idle trial {trial}: after an idle period {latency:?}"
    );
    latency
}

/// The idle shape of NFR-19 (story 1.5 of #23): after the pipeline is warm it stays without a
/// record for [`IDLE`] while the connections of the application pool live only
/// [`IDLE_POOL_LIFETIME`], and the next revocation must still reach every pod inside the budget.
/// The shape runs [`IDLE_TRIALS`] times on one rig, each trial its own idle after which the
/// connections aged out again, and every trial must stay below [`NFR_19_TEST_BUDGET`].
/// FR-9 bounds what the idle costs: the median latency of the trials may exceed the median of the
/// [`WARM_SAMPLES`] revocations measured right before the first idle by at most
/// [`FR_9_IDLE_EXPIRY_BUDGET`]. The median, not each trial, is held to that budget because FR-9
/// is about the cost of the expiry, not about the scheduling of the host: alone the test met the
/// budget in every run, but beside other tests on a CI runner one trial came out at 102 ms over the
/// warm median while no connection was opened on its path (apply 28 ms, the relay's mark 115 ms),
/// a stage delayed by the runner rather than by an expired connection. An expiry that the pool did
/// not pay for in the background costs every trial, so it still moves the median.
/// The connections that were idle when the idle began reach their lifetime during it and are
/// replaced: the test asserts that connections were opened during each idle, so the expiry the
/// production pool meets after 30 quiet minutes did happen. The pool pays for the expiry in the
/// background: it keeps a warm floor of `WARM_CONNECTIONS` open (below `DATABASE_MAX_CONNECTIONS`)
/// and retires the connections that reached their lifetime one at a time, so the revocation finds
/// an idle connection for each one it holds while a replacement is opened. With a warm floor of one
/// connection, and with sqlx closing every expired connection at its return, the pool was short of
/// idle connections after the idle and the revocation opened them itself: 200 to 430 ms on the CI
/// runner. The test prints the stages of each revocation after an idle and the connections opened
/// while it ran.
///
/// The Kafka clients cannot be aged out the same way: `connections_max_idle` and
/// `metadata_topic_cache_ttl` are fixed to "keep" inside the Kafka adapter of IAM and are not part
/// of its public settings, and the broker's own `connections.max.idle.ms` (10 minutes) is a
/// setting of the shared compose broker. The unit test
/// `the_kafka_client_keeps_idle_connections_and_topic_metadata` of the IAM infrastructure crate
/// asserts that the settings every client is built from keep its connections and topic metadata
/// while idle; the 5, 10 and 15 minute idle runs of the QA stack
/// cover the broker side (`docs/operations.md`).
#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_revocation_after_an_idle_period_is_enforced_within_the_budget(pool: PgPool) {
    let waits = iam_application::outbox_relay::POLL_INTERVAL
        .saturating_add(DEFAULT_KAFKA_FETCH_MAX_WAIT)
        .saturating_mul(10);
    assert!(
        IDLE > waits,
        "the idle {IDLE:?} is not long against {waits:?}"
    );
    assert!(
        IDLE > IDLE_POOL_LIFETIME.saturating_mul(3),
        "the idle {IDLE:?} does not age the pool connections out"
    );
    let rig = Rig::start_with(&pool, Consumer::Production, |config| {
        config.database.max_lifetime = IDLE_POOL_LIFETIME;
    })
    .await;
    let idle = sessions("idle", IDLE_SESSIONS);
    let pods = two_pods(&rig, &tokens_of(&idle)).await;
    for session in &idle {
        let ready = enforced(&pods, &credential(session), StatusCode::OK, Instant::now()).await;
        assert!(ready < SETTLE);
    }
    let (prime, rest) = idle.split_first().unwrap();
    let (warm, after_idle) = rest.split_at(WARM_SAMPLES);

    assert!(revocation_latency(&rig, &pods, prime).await < SETTLE);
    let mut warm_samples = Vec::with_capacity(warm.len());
    for session in warm {
        warm_samples.push(revocation_latency(&rig, &pods, session).await);
    }
    let warmed = percentile(&warm_samples, 50);

    let mut trials = Vec::with_capacity(after_idle.len());
    for (trial, session) in (1..).zip(after_idle) {
        trials.push(idle_trial(&rig, &pods, session, trial, warmed).await);
    }
    let latency = percentile(&trials, 50);
    let added = latency.saturating_sub(warmed);

    eprintln!(
        "NFR-19 compose measurement (median of {IDLE_TRIALS} idle trials): acknowledgement to 401 on every pod {latency:?} (trials {trials:?}), warm median {warmed:?} of {WARM_SAMPLES}, added by the idle {added:?}; FR-9 idle budget {FR_9_IDLE_EXPIRY_BUDGET:?}"
    );
    assert_applied_once(&rig, i64::try_from(idle.len()).unwrap()).await;
    assert_eq!(trials.len(), IDLE_TRIALS);
    assert!(
        added <= FR_9_IDLE_EXPIRY_BUDGET,
        "the idle added {added:?} to the warm median {warmed:?} (median after the idle {latency:?}, trials {trials:?}, warm samples {warm_samples:?})"
    );
    stop_pods(pods).await;
    rig.stop().await;
}

/// The idle waits that a revocation can meet after the broker acknowledged it, at their defaults,
/// add up to a fraction of the budget: the relay wakes on the outbox notification and otherwise
/// polls every `POLL_INTERVAL`, the tail fetch returns as soon as a record exists and waits at
/// most `KAFKA_FETCH_MAX_WAIT` otherwise, the snapshot builder publishes every `PUBLISH_INTERVAL`
/// and the apply thread ticks every `RECLAIM_INTERVAL`. The consumer's poll returns on the first
/// record, so it adds no idle wait. The stages that do work (the commit of the change, the Kafka
/// append) are measured by the test above.
#[test]
fn the_idle_waits_of_the_stages_leave_most_of_the_budget_to_the_work() {
    let idle = iam_application::outbox_relay::POLL_INTERVAL
        + DEFAULT_KAFKA_FETCH_MAX_WAIT
        + iam_infrastructure::PUBLISH_INTERVAL
        + RECLAIM_INTERVAL;
    assert!(
        idle <= NFR_19_TEST_BUDGET / 2,
        "the idle waits {idle:?} take more than half of {NFR_19_TEST_BUDGET:?}"
    );
}
