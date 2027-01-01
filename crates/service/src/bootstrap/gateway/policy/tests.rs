use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use iam_domain::{
    PolicyDigestValue, PolicyLogTailError, PolicyTailLog, PolicyVersion, PolicyView as _,
    TailBatch, Violation,
};
use test_support::anti_entropy::{HashDigest, TextHeadCodec};
use test_support::boot_clock::FakeBootClock;
use test_support::clock::FixedClock;
use test_support::log::LogRecorder;
use test_support::policy_bootstrap_log::{FakePolicyBootstrapLog, framed_row};
use test_support::policy_tail_log::{FakePolicyTailLog, PollStep, batch, timed};
use test_support::rng::FakeRng;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::watch;

use super::{
    BOOTSTRAP_TASK, BootstrapBackoff, PolicyAdapters, TailAdapters, TailSettings, start_policy,
};
use crate::bootstrap::{TaskMode, TaskSupervisor};

const BOUND: Duration = Duration::from_secs(5);

fn adapters(log: FakePolicyBootstrapLog) -> PolicyAdapters {
    let mut adapters = PolicyAdapters::with(Arc::new(log), Arc::new(FakeBootClock::new()));
    adapters.bootstrap.codec = Arc::new(TextHeadCodec);
    adapters.bootstrap.digest = Arc::new(HashDigest);
    adapters
}

fn supervisor() -> (watch::Sender<bool>, TaskSupervisor) {
    let (stop, stopping) = watch::channel(false);
    (stop, TaskSupervisor::new(TaskMode::Test, stopping))
}

async fn wait_for_snapshot(adapters: &PolicyAdapters) {
    for _ in 0..500 {
        if adapters.cell.current().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no snapshot was published");
}

#[tokio::test]
async fn an_empty_topic_bootstraps_the_pod_at_version_zero() {
    let adapters = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    wait_for_snapshot(&adapters).await;
    let snapshot = adapters.cell.current().unwrap();
    assert_eq!(snapshot.version(), PolicyVersion::ZERO);
    assert_eq!(snapshot.digest(), PolicyDigestValue::ZERO);
    assert_eq!(tasks.len(), 1, "{BOOTSTRAP_TASK} runs");
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    assert!(tokio::time::timeout(BOUND, death).await.unwrap().is_err());
}

#[tokio::test]
async fn a_topic_that_ends_in_an_incomplete_version_publishes_the_version_before_it() {
    let half_written = framed_row(
        0,
        "role/0192f6a0-0000-7000-8000-000000000001",
        Some("a"),
        1,
        (1, 2, PolicyDigestValue::ZERO),
    );
    let adapters = adapters(FakePolicyBootstrapLog::with(vec![half_written]));
    let (stop, mut tasks) = supervisor();
    let (log, _guard) = LogRecorder::install();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    wait_for_snapshot(&adapters).await;
    assert_eq!(
        adapters.cell.current().unwrap().version(),
        PolicyVersion::ZERO
    );
    eventually(|| {
        let lines = log.lines();
        let has = |name, value| lines.iter().any(|line| line.field(name) == Some(value));
        has("metric", "policy_bootstrap_seconds") && has("trailing", "1")
    })
    .await;
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_topic_that_cannot_be_read_is_logged_and_leaves_the_pod_not_started() {
    let (log, _guard) = LogRecorder::install();
    let adapters = adapters(FakePolicyBootstrapLog::with(Vec::new()).unavailable());
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(adapters.cell.current().is_none());
    let not_started = "ERROR the gateway bootstrap failed operation=policy.bootstrap \
                       dependency=message_broker error.kind=other error=the bootstrap failed: ";
    let failures = log.failures();
    assert!(
        failures
            .iter()
            .any(|failure| failure.starts_with(not_started)),
        "{failures:?}"
    );
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[test]
fn the_production_wiring_opens_nothing_until_the_first_read() {
    use crate::cli::GatewayArgs;
    use test_support::access_token::DEVELOPMENT_PUBLIC_KEYS_FILE;

    let mut args = GatewayArgs::default();
    args.service.app_env = Some("test".to_owned());
    args.service.tokens.public_keys_file = Some(DEVELOPMENT_PUBLIC_KEYS_FILE.to_owned());
    args.service.kafka.bootstrap_servers = Some("localhost:1".to_owned());
    args.service.kafka.security_protocol = Some("PLAINTEXT".to_owned());
    let config = crate::config::GatewayConfig::from_args(&args).unwrap();

    let adapters = PolicyAdapters::from_config(&config);

    assert!(adapters.cell.current().is_none());
    assert!(format!("{adapters:?}").starts_with("PolicyAdapters"));
}

/// A tail whose task panics on the first poll.
#[derive(Debug)]
struct PanickingTail;

#[async_trait::async_trait]
impl PolicyTailLog for PanickingTail {
    async fn poll(&self, _position: i64) -> Result<TailBatch, PolicyLogTailError> {
        panic!("a panic injected into the tail task");
    }

    async fn close(&self) {}
}

fn following(
    adapters: PolicyAdapters,
    log: Arc<dyn PolicyTailLog>,
    inspector: FakeTopicInspector,
) -> PolicyAdapters {
    adapters.following(TailAdapters {
        log,
        inspector: Arc::new(inspector),
        clock: Arc::new(FixedClock::at(std::time::SystemTime::UNIX_EPOCH)),
        rng: Arc::new(FakeRng::seeded(7)),
        settings: TailSettings {
            retry_delay: Duration::from_millis(1),
            ready_bound: Duration::ZERO,
            hard_bound: Duration::from_secs(15),
            derived_check_interval: Duration::from_secs(1),
        },
    })
}

async fn eventually(mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the condition did not come true");
}

#[tokio::test]
async fn a_topic_that_passes_its_verdict_lets_the_pod_start_and_follow_the_topic() {
    let tail = Arc::new(FakePolicyTailLog::scripted(Vec::new(), 0));
    let adapters = following(
        adapters(FakePolicyBootstrapLog::with(Vec::new())),
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    wait_for_snapshot(&adapters).await;
    eventually(|| !tail.positions().is_empty()).await;
    assert_eq!(tail.positions().first(), Some(&0));
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    assert!(tokio::time::timeout(BOUND, death).await.unwrap().is_err());
    assert_eq!(tail.closes(), 1);
}

#[tokio::test]
async fn a_topic_that_breaks_a_rule_keeps_the_pod_from_starting() {
    let violation = Violation::new("cleanup.policy", "compact", "delete");
    let inspector = FakeTopicInspector::failing(vec![violation]);
    let log = FakePolicyBootstrapLog::with(Vec::new());
    let adapters = following(
        adapters(log),
        Arc::new(FakePolicyTailLog::scripted(Vec::new(), 0)),
        inspector,
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(adapters.cell.current().is_none());
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_fence_rebootstraps_the_pod_and_the_tail_follows_again() {
    let log = Arc::new(FakePolicyBootstrapLog::with(Vec::new()));
    let tail = Arc::new(FakePolicyTailLog::scripted(
        vec![PollStep::Batch(batch(Vec::new(), 5, 9))],
        0,
    ));
    let mut base = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    base.log = Arc::<FakePolicyBootstrapLog>::clone(&log);
    let adapters = following(
        base,
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    eventually(|| log.captures() >= 2 && tail.positions().len() >= 2).await;
    assert_eq!(
        adapters.cell.current().unwrap().version(),
        PolicyVersion::ZERO,
        "the pod keeps serving"
    );
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_panic_in_the_tail_task_is_logged_and_ends_the_gateway() {
    let (log, _guard) = LogRecorder::install();
    let adapters = following(
        adapters(FakePolicyBootstrapLog::with(Vec::new())),
        Arc::new(PanickingTail),
        FakeTopicInspector::passing(),
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    assert_eq!(tokio::time::timeout(BOUND, death).await.unwrap(), Ok(()));
    assert_eq!(
        log.failures(),
        [
            "ERROR the policy tail task died; the gateway exits operation=policy.follow \
             dependency=process error.kind=panic"
        ]
    );
    stop.send_replace(true);
    tasks.stop(BOUND).await;
}

/// A draw that always gives the longest delay below a bound of one minute.
#[derive(Debug)]
struct LongestDraw;

impl iam_domain::Rng for LongestDraw {
    fn next_u64(&self) -> u64 {
        60_000
    }
}

/// A fence on the first poll: the position 0 lies below the partition's first offset.
fn fencing_tail() -> Arc<FakePolicyTailLog> {
    Arc::new(FakePolicyTailLog::scripted(
        vec![PollStep::Batch(batch(Vec::new(), 5, 9))],
        0,
    ))
}

#[tokio::test]
async fn a_gateway_that_stops_during_the_rebootstrap_delay_ends_without_a_death() {
    let log = Arc::new(FakePolicyBootstrapLog::with(Vec::new()));
    let tail = fencing_tail();
    let mut base = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    base.log = Arc::<FakePolicyBootstrapLog>::clone(&log);
    let mut adapters = following(
        base,
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    if let Some(tail) = adapters.tail.as_mut() {
        tail.rng = Arc::new(LongestDraw);
        tail.settings.ready_bound = Duration::from_mins(1);
    }
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();
    eventually(|| tail.closes() == 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(log.closes(), 1, "the pod waits before it rebootstraps");
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    assert!(tokio::time::timeout(BOUND, death).await.unwrap().is_err());
}

/// A topic whose reads fail four times once the first bootstrap closed its connection, so the
/// pod starts and its first rebootstrap after a fence fails before a later one succeeds.
#[derive(Debug)]
struct FlakyBootstrapLog {
    inner: FakePolicyBootstrapLog,
    failures: AtomicUsize,
}

impl FlakyBootstrapLog {
    const FAILURES: usize = 4;

    fn refusing(&self) -> Option<PolicyLogTailError> {
        if self.inner.closes() == 0 || self.failures.load(Ordering::SeqCst) >= Self::FAILURES {
            return None;
        }
        self.failures.fetch_add(1, Ordering::SeqCst);
        Some(PolicyLogTailError::Unavailable(Box::new(
            std::io::Error::other("the flaky topic is unavailable"),
        )))
    }
}

#[async_trait::async_trait]
impl iam_domain::PolicyBootstrapLog for FlakyBootstrapLog {
    async fn stable_end(&self) -> Result<i64, PolicyLogTailError> {
        match self.refusing() {
            Some(error) => Err(error),
            None => self.inner.stable_end().await,
        }
    }

    async fn read_framed(
        &self,
        from: i64,
        up_to: i64,
    ) -> Result<Vec<iam_domain::FramedRecord>, PolicyLogTailError> {
        match self.refusing() {
            Some(error) => Err(error),
            None => self.inner.read_framed(from, up_to).await,
        }
    }

    async fn close(&self) {
        self.inner.close().await;
    }
}

#[tokio::test]
async fn a_rebootstrap_that_fails_waits_and_tries_again() {
    let log = Arc::new(FlakyBootstrapLog {
        inner: FakePolicyBootstrapLog::with(Vec::new()),
        failures: AtomicUsize::new(0),
    });
    let tail = fencing_tail();
    let mut base = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    base.log = Arc::<FlakyBootstrapLog>::clone(&log);
    let adapters = following(
        base,
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    eventually(|| {
        log.failures.load(Ordering::SeqCst) == FlakyBootstrapLog::FAILURES
            && tail.positions().len() >= 2
    })
    .await;
    assert_eq!(
        adapters.cell.current().unwrap().version(),
        PolicyVersion::ZERO,
        "the pod keeps serving while the rebootstrap fails"
    );
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_tail_whose_apply_thread_died_ends_as_not_stopped() {
    use iam_infrastructure::{PUBLISH_INTERVAL, PolicySnapshotBuilder};

    use super::super::apply_thread::ApplyThread;
    use super::{Installed, tail_loop};

    let record = framed_row(
        0,
        "role/0192f6a0-0000-7000-8000-000000000001",
        Some("a"),
        1,
        (1, 2, PolicyDigestValue::ZERO),
    );
    let tail = Arc::new(FakePolicyTailLog::scripted(
        vec![PollStep::Batch(batch(vec![timed(record, None)], 0, 1))],
        1,
    ));
    let adapters = following(
        adapters(FakePolicyBootstrapLog::with(Vec::new())),
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    let builder = PolicySnapshotBuilder::new(
        adapters.snapshot.clone(),
        Arc::clone(&adapters.cell),
        PUBLISH_INTERVAL,
    );
    let (thread, death) = ApplyThread::spawn(builder, Arc::clone(&adapters.cell)).unwrap();
    thread
        .run_on_thread(|_builder| panic!("injected panic of the apply thread"))
        .unwrap();
    tokio::time::timeout(BOUND, death).await.unwrap().unwrap();
    let (_stop, stopping) = watch::channel(false);
    let installed = Installed {
        incomplete: None,
        tail_from: 0,
        read_to: 0,
    };

    let stopped = tail_loop(
        adapters.clone(),
        adapters.tail.clone().unwrap(),
        Arc::new(thread),
        installed,
        stopping,
    )
    .await;

    assert!(!stopped);
    assert_eq!(tail.positions(), vec![0]);
}

/// A writer into a shared buffer, for the text a log line is formatted to.
#[derive(Debug, Clone, Default)]
struct Written(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn the_rebootstrap_delay_is_logged_in_milliseconds_and_capped() {
    let written = Written::default();
    let writer = written.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);

    super::log_rebootstrap_delay(Duration::from_millis(250));
    super::log_rebootstrap_delay(Duration::MAX);
    drop(guard);

    let text = String::from_utf8(
        written
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    )
    .unwrap();
    assert!(text.contains("delay_ms=250"), "{text}");
    assert!(text.contains(&format!("delay_ms={}", u64::MAX)), "{text}");
}

#[tokio::test]
async fn a_cluster_that_cannot_be_asked_is_asked_again_until_the_gateway_stops() {
    let inspector = Arc::new(FakeTopicInspector::unreachable());
    let mut adapters = following(
        adapters(FakePolicyBootstrapLog::with(Vec::new())),
        Arc::new(FakePolicyTailLog::scripted(Vec::new(), 0)),
        FakeTopicInspector::passing(),
    );
    if let Some(tail) = adapters.tail.as_mut() {
        tail.inspector = Arc::<FakeTopicInspector>::clone(&inspector);
    }
    let (stop, mut tasks) = supervisor();
    let (log, _guard) = LogRecorder::install();

    let death = start_policy(&adapters, &mut tasks).unwrap();
    eventually(|| inspector.inspections() >= 2).await;

    assert!(adapters.cell.current().is_none());
    assert_eq!(
        log.failures()[0],
        "ERROR the state topic cannot be inspected; the gateway does not start yet \
         operation=kafka.inspect_topics dependency=message_broker error.kind=other error=the \
         Kafka cluster is unavailable: in-memory cluster outage"
    );
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_pod_without_a_tail_has_no_gate_to_pass_and_is_bootstrapped_after_its_bootstrap() {
    let adapters = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    let (stop, mut tasks) = supervisor();
    assert!(!adapters.status.is_bootstrapped());

    let death = start_policy(&adapters, &mut tasks).unwrap();

    wait_for_snapshot(&adapters).await;
    eventually(|| adapters.status.is_bootstrapped()).await;
    assert!(adapters.status.are_config_gates_passed());
    assert!(!adapters.status.is_rebootstrapping());
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_topic_that_breaks_a_rule_leaves_the_gates_unpassed_and_the_pod_unbootstrapped() {
    let violation = Violation::new("cleanup.policy", "compact", "delete");
    let adapters = following(
        adapters(FakePolicyBootstrapLog::with(Vec::new())),
        Arc::new(FakePolicyTailLog::scripted(Vec::new(), 0)),
        FakeTopicInspector::failing(vec![violation]),
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(!adapters.status.are_config_gates_passed());
    assert!(!adapters.status.is_bootstrapped());
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_fenced_pod_is_rebootstrapping_until_the_new_snapshot_is_installed() {
    let log = Arc::new(FakePolicyBootstrapLog::with(Vec::new()));
    let tail = fencing_tail();
    let mut base = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    base.log = Arc::<FakePolicyBootstrapLog>::clone(&log);
    let mut waiting = following(
        base,
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    if let Some(tail) = waiting.tail.as_mut() {
        tail.rng = Arc::new(LongestDraw);
        tail.settings.ready_bound = Duration::from_mins(1);
    }
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&waiting, &mut tasks).unwrap();
    eventually(|| waiting.status.is_rebootstrapping()).await;

    assert!(waiting.status.is_bootstrapped(), "the first bootstrap held");
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[tokio::test]
async fn a_completed_rebootstrap_lifts_the_flag() {
    let log = Arc::new(FakePolicyBootstrapLog::with(Vec::new()));
    let tail = fencing_tail();
    let mut base = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    base.log = Arc::<FakePolicyBootstrapLog>::clone(&log);
    let adapters = following(
        base,
        Arc::<FakePolicyTailLog>::clone(&tail),
        FakeTopicInspector::passing(),
    );
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    eventually(|| log.captures() >= 2 && tail.positions().len() >= 2).await;
    assert!(!adapters.status.is_rebootstrapping());
    assert!(adapters.status.is_bootstrapped());
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

fn readiness_config() -> crate::config::GatewayConfig {
    use test_support::access_token::DEVELOPMENT_PUBLIC_KEYS_FILE;

    let mut args = crate::cli::GatewayArgs::default();
    args.service.app_env = Some("test".to_owned());
    args.service.tokens.public_keys_file = Some(DEVELOPMENT_PUBLIC_KEYS_FILE.to_owned());
    args.service.kafka.bootstrap_servers = Some("localhost:9092".to_owned());
    args.service.kafka.security_protocol = Some("PLAINTEXT".to_owned());
    args.pod_name = Some("gateway-0".to_owned());
    crate::config::GatewayConfig::from_args(&args).unwrap()
}

#[tokio::test]
async fn the_peer_readiness_checker_runs_beside_the_prober_when_the_readiness_is_wired() {
    use iam_application::{EndpointDirectory, FreshnessState, ZoneSource};
    use iam_domain::{FreshnessRule, WatchTarget};
    use test_support::peer_freshness_client::FakePeerFreshnessClient;
    use test_support::peer_freshness_reader::FakePeerFreshnessReader;
    use test_support::policy_log_probe::FakePolicyLogProbe;

    use crate::bootstrap::gateway::freshness::FreshnessAdapters;
    use crate::bootstrap::gateway::readiness::ReadinessAdapters;

    let clock = Arc::new(FakeBootClock::new());
    let freshness = FreshnessAdapters {
        state: Arc::new(FreshnessState::new(
            FreshnessRule::new(Duration::from_secs(15), Duration::from_secs(2)),
            Arc::<FakeBootClock>::clone(&clock),
        )),
        probe: Arc::new(FakePolicyLogProbe::scripted(Vec::new())),
        peers: Arc::new(FakePeerFreshnessClient::new()),
        clock: Arc::<FakeBootClock>::clone(&clock),
        probe_interval: Duration::from_secs(1),
    };
    let peers = WatchTarget {
        namespace: "iam".to_owned(),
        service: "iam-gateway-peers".to_owned(),
    };
    let directory = EndpointDirectory::new(ZoneSource {
        peers: peers.clone(),
        pod: Some("gateway-0".to_owned()),
        explicit: None,
    });
    let readiness = ReadinessAdapters::with(
        &readiness_config(),
        &directory,
        peers,
        Arc::new(FakePeerFreshnessReader::new()),
        Arc::new(FakeRng::seeded(1)),
    );
    let adapters = adapters(FakePolicyBootstrapLog::with(Vec::new()))
        .proving(freshness)
        .comparing(readiness);
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    assert_eq!(
        tasks.len(),
        3,
        "the prober, the peer checker and the bootstrap run"
    );
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    assert!(tokio::time::timeout(BOUND, death).await.unwrap().is_err());
}

#[test]
fn readiness_without_a_freshness_state_changes_no_cross_check() {
    use iam_application::{EndpointDirectory, ZoneSource};
    use iam_domain::WatchTarget;
    use test_support::peer_freshness_reader::FakePeerFreshnessReader;

    use crate::bootstrap::gateway::readiness::ReadinessAdapters;

    let peers = WatchTarget {
        namespace: "iam".to_owned(),
        service: "iam-gateway-peers".to_owned(),
    };
    let directory = EndpointDirectory::new(ZoneSource {
        peers: peers.clone(),
        pod: None,
        explicit: None,
    });
    let readiness = ReadinessAdapters::with(
        &readiness_config(),
        &directory,
        peers,
        Arc::new(FakePeerFreshnessReader::new()),
        Arc::new(FakeRng::seeded(1)),
    );

    let wired = adapters(FakePolicyBootstrapLog::with(Vec::new())).comparing(readiness);

    assert!(wired.freshness.is_none());
    assert!(wired.readiness.is_some());
}

/// The apply thread of `adapters`, alive, or dead after an injected panic.
async fn apply_thread(
    adapters: &PolicyAdapters,
    alive: bool,
) -> super::super::apply_thread::ApplyThread {
    use iam_infrastructure::{PUBLISH_INTERVAL, PolicySnapshotBuilder};

    use super::super::apply_thread::ApplyThread;

    let builder = PolicySnapshotBuilder::new(
        adapters.snapshot.clone(),
        Arc::clone(&adapters.cell),
        PUBLISH_INTERVAL,
    );
    let (thread, death) = ApplyThread::spawn(builder, Arc::clone(&adapters.cell)).unwrap();
    if !alive {
        thread
            .run_on_thread(|_builder| panic!("injected panic of the apply thread"))
            .unwrap();
        tokio::time::timeout(BOUND, death).await.unwrap().unwrap();
    }
    thread
}

#[tokio::test]
async fn a_bootstrap_whose_install_fails_covers_no_offset_of_the_captured_end() {
    let adapters = adapters(FakePolicyBootstrapLog::scripted(Vec::new(), &[5]));
    let thread = apply_thread(&adapters, false).await;

    let installed = super::bootstrap(&adapters, &thread).await;

    assert!(installed.is_err());
    assert!(!adapters.high_water.covers(0));
    assert!(!adapters.high_water.covers(4));
}

#[tokio::test]
async fn a_bootstrap_publishes_its_captured_end_only_once_the_snapshot_is_installed() {
    let adapters = adapters(FakePolicyBootstrapLog::scripted(Vec::new(), &[5]));
    let thread = apply_thread(&adapters, true).await;

    let installed = super::bootstrap(&adapters, &thread).await.unwrap();

    assert!(installed.read_to > 0);
    assert!(adapters.high_water.covers(installed.read_to - 1));
    assert!(!adapters.high_water.covers(installed.read_to));
}

#[tokio::test]
async fn a_rebootstrap_over_a_shorter_topic_lowers_the_high_water() {
    let adapters = adapters(FakePolicyBootstrapLog::scripted(Vec::new(), &[5]));
    adapters.high_water.capture(50);
    let thread = apply_thread(&adapters, true).await;

    let installed = super::bootstrap(&adapters, &thread).await.unwrap();

    assert!(adapters.high_water.covers(installed.read_to - 1));
    assert!(
        !adapters.high_water.covers(40),
        "an old end must not cover the head offsets of a recreated topic"
    );
}

/// A topic that cannot be read until it is repaired.
#[derive(Debug)]
struct RepairableLog {
    inner: FakePolicyBootstrapLog,
    broken: AtomicBool,
    attempts: AtomicUsize,
}

impl RepairableLog {
    fn refusing(&self) -> Option<PolicyLogTailError> {
        self.broken.load(Ordering::SeqCst).then(|| {
            PolicyLogTailError::Unavailable(Box::new(std::io::Error::other(
                "the topic holds a malformed record",
            )))
        })
    }
}

#[async_trait::async_trait]
impl iam_domain::PolicyBootstrapLog for RepairableLog {
    async fn stable_end(&self) -> Result<i64, PolicyLogTailError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        match self.refusing() {
            Some(error) => Err(error),
            None => self.inner.stable_end().await,
        }
    }

    async fn read_framed(
        &self,
        from: i64,
        up_to: i64,
    ) -> Result<Vec<iam_domain::FramedRecord>, PolicyLogTailError> {
        match self.refusing() {
            Some(error) => Err(error),
            None => self.inner.read_framed(from, up_to).await,
        }
    }

    async fn close(&self) {
        self.inner.close().await;
    }
}

#[tokio::test]
async fn a_pod_whose_bootstrap_failed_recovers_once_the_topic_is_repaired() {
    let log = Arc::new(RepairableLog {
        inner: FakePolicyBootstrapLog::with(Vec::new()),
        broken: AtomicBool::new(true),
        attempts: AtomicUsize::new(0),
    });
    let mut adapters = adapters(FakePolicyBootstrapLog::with(Vec::new()));
    adapters.log = Arc::<RepairableLog>::clone(&log);
    adapters.backoff = BootstrapBackoff {
        initial: Duration::from_millis(5),
        max: Duration::from_millis(20),
    };
    let (stop, mut tasks) = supervisor();

    let death = start_policy(&adapters, &mut tasks).unwrap();

    eventually(|| log.attempts.load(Ordering::SeqCst) >= 4).await;
    assert!(
        adapters.cell.current().is_none(),
        "the pod stays without a snapshot while the topic is broken"
    );
    assert!(!adapters.status.is_bootstrapped());
    log.broken.store(false, Ordering::SeqCst);
    wait_for_snapshot(&adapters).await;
    // The pod marks itself bootstrapped right after it publishes the snapshot.
    eventually(|| adapters.status.is_bootstrapped()).await;
    stop.send_replace(true);
    assert_eq!(tasks.stop(BOUND).await, crate::bootstrap::TaskStop::Drained);
    drop(death);
}

#[test]
fn the_bootstrap_backoff_doubles_from_its_start_and_stops_at_its_bound() {
    let backoff = BootstrapBackoff::DEFAULT;

    let seconds: Vec<u64> = (1..=8)
        .map(|failure| backoff.delay(failure).as_secs())
        .collect();

    assert_eq!(seconds, [1, 2, 4, 8, 16, 30, 30, 30]);
    assert_eq!(backoff.delay(0), backoff.initial);
    assert_eq!(backoff.delay(u32::MAX), backoff.max);
}

#[test]
fn the_events_of_a_troubled_bootstrap_carry_their_values() {
    let (recorder, _guard) = LogRecorder::install();

    super::log_bootstrap_seconds(1.5);
    super::log_incomplete(9);
    super::log_bootstrap_retry(2, Duration::from_millis(250));
    super::log_topic_broken("retention.ms");
    super::log_fenced(&iam_application::FenceCause::ConflictingContent);

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.message, line.fields))
        .collect();
    let expected = [
        (
            tracing::Level::INFO,
            "gateway bootstrap finished".to_owned(),
            vec![
                ("metric".to_owned(), "policy_bootstrap_seconds".to_owned()),
                ("seconds".to_owned(), "1.5".to_owned()),
            ],
        ),
        (
            tracing::Level::WARN,
            "the state topic ends in a version that is not complete; the pod serves the version before it".to_owned(),
            vec![
                ("trailing".to_owned(), "9".to_owned()),
            ],
        ),
        (
            tracing::Level::WARN,
            "the bootstrap failed; the pod stays not ready and tries again after the delay".to_owned(),
            vec![
                ("attempts".to_owned(), "2".to_owned()),
                ("delay_ms".to_owned(), "250".to_owned()),
            ],
        ),
        (
            tracing::Level::ERROR,
            "the state topic breaks a configuration rule; the gateway does not start until it passes".to_owned(),
            vec![
("operation".to_owned(), "kafka.check_topics".to_owned()),
("dependency".to_owned(), "message_broker".to_owned()),
("error.kind".to_owned(), "configuration".to_owned()),
                ("violations".to_owned(), "retention.ms".to_owned()),
            ],
        ),
        (
            tracing::Level::ERROR,
            "the policy tail fenced itself; the pod keeps its last verified snapshot and rebootstraps".to_owned(),
            vec![
("operation".to_owned(), "policy.follow".to_owned()),
("dependency".to_owned(), "message_broker".to_owned()),
("error.kind".to_owned(), "invariant_broken".to_owned()),
                ("error".to_owned(), "a record of an applied version carries conflicting content".to_owned()),
                ("metric".to_owned(), "policy_fenced".to_owned()),
            ],
        ),
    ];
    assert_eq!(lines, expected);
}
