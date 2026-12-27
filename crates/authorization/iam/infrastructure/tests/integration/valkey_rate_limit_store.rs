//! `ValkeyRateLimitStore` against the compose Valkey (Story 12.2): the GCRA decisions of the
//! script, the key and its expiry, and the reload of a script that Valkey lost.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use iam_domain::{
    RateCheck, RateDecision, RateDecisionRule, RateKey, RateKeyKind, RateKeyParts,
    RateLimitStore as _, RateLimitStoreError, RatePolicyId,
};
use iam_infrastructure::{Sha256RequestDigester, ValkeyEndpoint, ValkeyRateLimitStore};
use shared_domain::UuidGenerator as _;
use shared_infrastructure::id::UuidV7Generator;

#[expect(
    clippy::disallowed_methods,
    reason = "the test stack is described by the environment"
)]
fn stack_variable(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set; run the tests through `make`"))
}

fn url() -> String {
    stack_variable("RATE_LIMIT_STORE_URL")
}

fn store() -> ValkeyRateLimitStore {
    ValkeyRateLimitStore::new(ValkeyEndpoint::parse(&url()).unwrap())
}

async fn valkey() -> redis::aio::MultiplexedConnection {
    redis::Client::open(url())
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap()
}

fn policy() -> RatePolicyId {
    RatePolicyId::from_uuid(UuidV7Generator.generate())
}

fn key(ip: &str) -> RateKey {
    let parts = RateKeyParts {
        ip: Some(ip),
        ..RateKeyParts::default()
    };
    RateKey::new(RateKeyKind::Ip, &parts, &Sha256RequestDigester).unwrap()
}

async fn expiry_millis(policy: &RatePolicyId, key: &RateKey) -> i64 {
    let mut connection = valkey().await;
    redis::cmd("PTTL")
        .arg(ValkeyRateLimitStore::key_of(policy, key))
        .query_async(&mut connection)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_request_over_the_steady_rate_is_rejected_until_one_interval_has_passed() {
    let store = store();
    let (policy, key) = (policy(), key("203.0.113.10"));
    let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);

    let first = store.check(&policy, &key, &rule).await.unwrap();
    let second = store.check(&policy, &key, &rule).await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let third = store.check(&policy, &key, &rule).await.unwrap();

    assert_eq!(first, RateDecision::Admit);
    let RateDecision::Reject { retry_after } = second else {
        panic!("the second request must be rejected, got {second:?}");
    };
    assert!(retry_after > Duration::ZERO && retry_after <= Duration::from_millis(100));
    assert_eq!(third, RateDecision::Admit);
}

#[tokio::test]
async fn a_burst_is_admitted_above_the_steady_rate_and_then_rejected() {
    let store = store();
    let (policy, key) = (policy(), key("203.0.113.11"));
    let rule = RateDecisionRule::new(1, Duration::from_mins(1), 2);

    let mut decisions = Vec::new();
    for _ in 0..4 {
        decisions.push(store.check(&policy, &key, &rule).await.unwrap());
    }

    assert!(decisions[..3].iter().all(|decision| decision.is_admitted()));
    let RateDecision::Reject { retry_after } = decisions[3] else {
        panic!("the fourth request must be rejected");
    };
    assert!(retry_after > Duration::ZERO && retry_after <= Duration::from_mins(1));
}

#[tokio::test]
async fn the_counters_of_two_keys_and_two_policies_are_independent() {
    let store = store();
    let (first, second) = (policy(), policy());
    let rule = RateDecisionRule::new(1, Duration::from_mins(1), 0);

    let one = store
        .check(&first, &key("203.0.113.12"), &rule)
        .await
        .unwrap();
    let other_key = store
        .check(&first, &key("203.0.113.13"), &rule)
        .await
        .unwrap();
    let other_policy = store
        .check(&second, &key("203.0.113.12"), &rule)
        .await
        .unwrap();
    let again = store
        .check(&first, &key("203.0.113.12"), &rule)
        .await
        .unwrap();

    assert!(one.is_admitted() && other_key.is_admitted() && other_policy.is_admitted());
    assert!(!again.is_admitted());
}

#[tokio::test]
async fn a_counter_is_one_key_of_the_policy_and_the_key_hash_that_expires_with_its_period() {
    let store = store();
    let (policy, key) = (policy(), key("203.0.113.14"));
    let rule = RateDecisionRule::new(1, Duration::from_secs(30), 0);

    store.check(&policy, &key, &rule).await.unwrap();

    let name = ValkeyRateLimitStore::key_of(&policy, &key);
    assert_eq!(name, format!("rl:{policy}:{}", key.key_hash()));
    assert!(!name.contains("203.0.113.14"));
    let expiry = expiry_millis(&policy, &key).await;
    assert!((1..=30_001).contains(&expiry), "expiry of {expiry} ms");
}

#[tokio::test]
async fn a_script_that_valkey_lost_is_loaded_again_and_the_request_is_decided_normally() {
    let store = store();
    let (policy, key) = (policy(), key("203.0.113.15"));
    let rule = RateDecisionRule::new(1, Duration::from_mins(1), 0);
    assert_eq!(
        store.check(&policy, &key, &rule).await.unwrap(),
        RateDecision::Admit
    );
    let mut connection = valkey().await;
    let flushed: String = redis::cmd("SCRIPT")
        .arg("FLUSH")
        .query_async(&mut connection)
        .await
        .unwrap();

    let after = store.check(&policy, &key, &rule).await.unwrap();

    assert_eq!(flushed, "OK");
    assert!(
        matches!(after, RateDecision::Reject { .. }),
        "the counter survives the flush, got {after:?}"
    );
    let fresh = store
        .check(&policy, &self::key("203.0.113.16"), &rule)
        .await
        .unwrap();
    assert_eq!(fresh, RateDecision::Admit);
}

/// A server that answers every command with an error reply, and the number of connections it took.
#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake Valkey on a free loopback port"
)]
fn erroring_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    drop(std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(std::thread::spawn(move || answer_with_errors(stream)));
        }
    }));
    (port, connections)
}

/// Replies `-ERR` once per command of each chunk, a command being an array that starts a line.
fn answer_with_errors(mut stream: TcpStream) {
    let mut buffer = [0_u8; 4096];
    while let Ok(read @ 1..) = stream.read(&mut buffer) {
        let text = String::from_utf8_lossy(buffer.get(..read).unwrap_or_default());
        let commands = text
            .split("\r\n")
            .filter(|line| line.starts_with('*'))
            .count();
        if stream
            .write_all("-ERR boom\r\n".repeat(commands).as_bytes())
            .is_err()
        {
            return;
        }
    }
}

#[tokio::test]
async fn a_call_that_fails_on_a_kept_connection_drops_it_and_the_next_call_reconnects() {
    let (port, connections) = erroring_server();
    let store = ValkeyRateLimitStore::new(
        ValkeyEndpoint::parse(&format!("redis://127.0.0.1:{port}")).unwrap(),
    );
    let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);

    let first = store.check(&policy(), &key("198.51.100.1"), &rule).await;
    let second = store.check(&policy(), &key("198.51.100.1"), &rule).await;

    assert!(first.is_err());
    assert!(second.is_err());
    assert_eq!(connections.load(Ordering::SeqCst), 2);
}

/// A server that answers the handshake of a connection and then never answers a script call, and
/// the number of connections it took.
#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake Valkey on a free loopback port"
)]
fn hanging_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    drop(std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(std::thread::spawn(move || stall_on_script(stream)));
        }
    }));
    (port, connections)
}

/// Replies `+OK` to every command until the script call, then holds the connection open without
/// ever answering.
fn stall_on_script(mut stream: TcpStream) {
    let mut buffer = [0_u8; 4096];
    while let Ok(read @ 1..) = stream.read(&mut buffer) {
        let text = String::from_utf8_lossy(buffer.get(..read).unwrap_or_default());
        if text.contains("EVALSHA") {
            std::thread::park();
        }
        let commands = text
            .split("\r\n")
            .filter(|line| line.starts_with('*'))
            .count();
        if stream
            .write_all("+OK\r\n".repeat(commands).as_bytes())
            .is_err()
        {
            return;
        }
    }
}

/// Whether a call of `store` is still unanswered after `bound`, which drops its future.
async fn hangs(store: &ValkeyRateLimitStore, bound: Duration) -> bool {
    let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);
    let key = key("198.51.100.2");
    let policy = policy();
    tokio::time::timeout(bound, store.check(&policy, &key, &rule))
        .await
        .is_err()
}

#[tokio::test]
async fn a_call_that_its_caller_drops_while_the_connection_hangs_drops_the_connection_too() {
    let (port, connections) = hanging_server();
    let store = ValkeyRateLimitStore::new(
        ValkeyEndpoint::parse(&format!("redis://127.0.0.1:{port}")).unwrap(),
    );
    let bound = Duration::from_millis(200);

    assert!(hangs(&store, bound).await, "the hung call must time out");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert!(hangs(&store, bound).await, "the hung call must time out");
    assert_eq!(
        connections.load(Ordering::SeqCst),
        2,
        "the second call must open a new connection, not reuse the hung one"
    );
}

/// The checks of a stage of three policies over one key.
fn stage<'check>(
    policies: [&'check RatePolicyId; 3],
    key: &'check RateKey,
    rules: [&'check RateDecisionRule; 3],
) -> [RateCheck<'check>; 3] {
    let [first, second, third] = policies;
    let [first_rule, second_rule, third_rule] = rules;
    [
        RateCheck {
            policy_id: first,
            key,
            rule: first_rule,
        },
        RateCheck {
            policy_id: second,
            key,
            rule: second_rule,
        },
        RateCheck {
            policy_id: third,
            key,
            rule: third_rule,
        },
    ]
}

#[tokio::test]
async fn a_stage_is_decided_in_order_and_its_first_rejection_ends_it_before_the_later_policies() {
    let store = store();
    let (loose, strict, later) = (policy(), policy(), policy());
    let key = key("203.0.113.17");
    let loose_rule = RateDecisionRule::new(100, Duration::from_mins(60), 10);
    let strict_rule = RateDecisionRule::new(1, Duration::from_mins(1), 0);
    let fresh = policy();
    let first = store
        .check_all(&stage(
            [&loose, &strict, &later],
            &key,
            [&loose_rule, &strict_rule, &loose_rule],
        ))
        .await
        .unwrap();
    let second = store
        .check_all(&stage(
            [&loose, &strict, &fresh],
            &key,
            [&loose_rule, &strict_rule, &loose_rule],
        ))
        .await
        .unwrap();

    assert_eq!(first, RateDecision::Admit);
    let RateDecision::Reject { retry_after } = second else {
        panic!("the strict policy must reject the second request, got {second:?}");
    };
    assert!(retry_after > Duration::from_secs(50) && retry_after <= Duration::from_mins(1));
    assert!(
        expiry_millis(&later, &key).await > 0,
        "the first call counts every policy"
    );
    assert_eq!(
        expiry_millis(&fresh, &key).await,
        -2,
        "no policy after the rejection is counted"
    );
}

/// A server that answers `+OK` to every command but the script call, which it refuses, and the
/// number of script calls it received.
#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake Valkey on a free loopback port"
)]
fn script_counting_server() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let scripts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&scripts);
    drop(std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let counted = Arc::clone(&counted);
            drop(std::thread::spawn(move || refuse_scripts(stream, &counted)));
        }
    }));
    (port, scripts)
}

/// Replies `-ERR` to each script call, counting it, and `+OK` to every other command.
fn refuse_scripts(mut stream: TcpStream, scripts: &AtomicUsize) {
    let mut buffer = [0_u8; 4096];
    while let Ok(read @ 1..) = stream.read(&mut buffer) {
        let text = String::from_utf8_lossy(buffer.get(..read).unwrap_or_default());
        let calls = text.matches("EVALSHA").count();
        scripts.fetch_add(calls, Ordering::SeqCst);
        let commands = text
            .split("\r\n")
            .filter(|line| line.starts_with('*'))
            .count();
        let reply = if calls > 0 {
            "-ERR boom\r\n".repeat(commands)
        } else {
            "+OK\r\n".repeat(commands)
        };
        if stream.write_all(reply.as_bytes()).is_err() {
            return;
        }
    }
}

#[tokio::test]
async fn every_policy_of_a_stage_reaches_valkey_in_one_script_call() {
    let (port, scripts) = script_counting_server();
    let store = ValkeyRateLimitStore::new(
        ValkeyEndpoint::parse(&format!("redis://127.0.0.1:{port}")).unwrap(),
    );
    let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);
    let (first, second, third) = (policy(), policy(), policy());
    let key = key("198.51.100.3");
    let checks: Vec<RateCheck<'_>> = [&first, &second, &third]
        .into_iter()
        .map(|policy_id| RateCheck {
            policy_id,
            key: &key,
            rule: &rule,
        })
        .collect();

    let outcome = store.check_all(&checks).await;

    assert!(outcome.is_err());
    assert_eq!(scripts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_stage_without_a_check_is_admitted_by_the_store_of_the_stack() {
    let store = store();

    let decision = store.check_all(&[]).await.unwrap();

    assert_eq!(decision, RateDecision::Admit);
}

/// A server that answers the first command of each connection, the `AUTH` of its handshake, only
/// after `delay`, then admits every script call, and the number of connections it took.
#[expect(
    clippy::disallowed_methods,
    reason = "an integration test serves its fake Valkey on a free loopback port"
)]
fn slow_handshake_server(delay: Duration) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    drop(std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(std::thread::spawn(move || admit_after(stream, delay)));
        }
    }));
    (port, connections)
}

/// Waits `delay` before the first reply; answers `{1, 0}` to a script call and `+OK` to every
/// other command.
fn admit_after(mut stream: TcpStream, delay: Duration) {
    let mut buffer = [0_u8; 4096];
    let mut pause = delay;
    while let Ok(read @ 1..) = stream.read(&mut buffer) {
        std::thread::sleep(std::mem::take(&mut pause));
        let text = String::from_utf8_lossy(buffer.get(..read).unwrap_or_default());
        let commands = text
            .split("\r\n")
            .filter(|line| line.starts_with('*'))
            .count();
        let reply = if text.contains("EVALSHA") {
            "*2\r\n:1\r\n:0\r\n"
        } else {
            "+OK\r\n"
        };
        if stream.write_all(reply.repeat(commands).as_bytes()).is_err() {
            return;
        }
    }
}

/// A store whose connection needs an `AUTH`, so that opening it takes a reply of the server.
fn authenticating_store(port: u16) -> ValkeyRateLimitStore {
    let url = format!("redis://:secret@127.0.0.1:{port}");
    ValkeyRateLimitStore::new(ValkeyEndpoint::parse(&url).unwrap())
}

#[tokio::test]
async fn a_connection_that_takes_longer_than_a_call_is_opened_once_and_used_by_a_later_call() {
    let (port, connections) = slow_handshake_server(Duration::from_millis(250));
    let store = authenticating_store(port);
    let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);
    let (policy, key) = (policy(), key("198.51.100.4"));

    let bound = Duration::from_millis(50);
    let first = tokio::time::timeout(bound, store.check(&policy, &key, &rule)).await;
    let later = store.check(&policy, &key, &rule).await.unwrap();

    assert!(first.is_err(), "the first call must be dropped");
    assert_eq!(later, RateDecision::Admit);
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn concurrent_calls_without_a_connection_open_exactly_one() {
    let (port, connections) = slow_handshake_server(Duration::from_millis(200));
    let store = Arc::new(authenticating_store(port));
    let calls: Vec<_> = (0..32)
        .map(|_| {
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);
                store.check(&policy(), &key("198.51.100.5"), &rule).await
            })
        })
        .collect();

    for call in calls {
        assert_eq!(call.await.unwrap().unwrap(), RateDecision::Admit);
    }
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_call_after_a_failed_attempt_to_connect_tries_again() {
    let (port, connections) = erroring_server();
    let store = authenticating_store(port);
    let rule = RateDecisionRule::new(10, Duration::from_secs(1), 0);

    let first = store.check(&policy(), &key("198.51.100.6"), &rule).await;
    let after_first = connections.load(Ordering::SeqCst);
    let second = store.check(&policy(), &key("198.51.100.6"), &rule).await;

    assert!(matches!(first, Err(RateLimitStoreError::Unavailable(_))));
    assert!(matches!(second, Err(RateLimitStoreError::Unavailable(_))));
    assert_eq!(after_first, 1);
    assert_eq!(connections.load(Ordering::SeqCst), 2);
}
