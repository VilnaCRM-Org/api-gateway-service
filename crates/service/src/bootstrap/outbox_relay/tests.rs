use std::sync::Arc;
use std::time::Duration;

use iam_application::{OutboxRelayPorts, OutboxRelaySettings, TopicVerdict};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use test_support::log::LogRecorder;
use test_support::outbox_store::FakeOutboxStore;
use test_support::policy_log_producer::FakePolicyLogProducer;
use test_support::singleton_leadership::FakeSingletonLeadership;
use test_support::topic_inspector::FakeTopicInspector;
use tokio::sync::{Notify, watch};

use super::{
    OutboxRelayAdapters, RECONNECT_DELAY, SessionGuard, forward_notifications, pause, session_guard,
};
use crate::config::tests::valid;
use crate::config::{AppEnv, Config};

/// A pool that points at a database that does not exist, so every connection attempt fails.
fn unreachable_pool() -> PgPool {
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://nobody:none@127.0.0.1:1/none")
        .unwrap()
}

fn adapters() -> OutboxRelayAdapters {
    OutboxRelayAdapters {
        ports: OutboxRelayPorts {
            store: Arc::new(FakeOutboxStore::new()),
            producer: Arc::new(FakePolicyLogProducer::acknowledging()),
            inspector: Arc::new(FakeTopicInspector::passing()),
        },
        settings: OutboxRelaySettings::default(),
        leadership: Arc::new(FakeSingletonLeadership::leading()),
        verdict: Arc::new(TopicVerdict::default()),
        listen_pool: unreachable_pool(),
        wake: Arc::new(Notify::new()),
        leading: Arc::new(watch::channel(false).0),
        anti_entropy: None,
    }
}

#[tokio::test]
async fn the_listener_ends_when_the_service_stops_while_this_replica_does_not_lead() {
    let (stop, stopping) = watch::channel(false);
    let handle = tokio::spawn(forward_notifications(adapters(), stopping));
    tokio::task::yield_now().await;

    stop.send_replace(true);

    handle.await.unwrap();
}

#[tokio::test]
async fn the_listener_does_not_start_when_the_service_is_stopping_already() {
    let (_stop, stopping) = watch::channel(true);

    forward_notifications(adapters(), stopping).await;
}

#[tokio::test]
async fn a_leader_whose_connection_fails_waits_before_it_tries_again_and_ends_with_the_service() {
    let adapters = adapters();
    adapters.leading.send_replace(true);
    let (stop, stopping) = watch::channel(false);
    let (log, _guard) = LogRecorder::install();
    let handle = tokio::spawn(forward_notifications(adapters, stopping));
    tokio::time::timeout(Duration::from_secs(10), async {
        while log.failures().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the failed connection was not logged in time");

    stop.send_replace(true);

    handle.await.unwrap();
    assert_eq!(
        log.failures(),
        [
            "WARN the outbox listener could not connect operation=outbox.listen \
             dependency=database error.kind=other error=the repository is unavailable: pool timed \
             out while waiting for an open connection"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_pause_lasts_the_reconnect_delay_while_the_service_runs() {
    let (_stop, mut stopping) = watch::channel(false);
    let started = tokio::time::Instant::now();

    pause(&mut stopping).await;

    assert_eq!(started.elapsed(), RECONNECT_DELAY);
}

#[tokio::test(start_paused = true)]
async fn a_pause_ends_early_when_the_service_stops() {
    let (_stop, mut stopping) = watch::channel(true);
    let started = tokio::time::Instant::now();

    pause(&mut stopping).await;

    assert_eq!(started.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn the_listener_has_a_pool_of_one_connection_to_its_own_url() {
    let mut config = Config::from_args(valid()).unwrap();
    config.relay.listen_url = "postgres://app:secret@db-direct:6432/app".to_owned().into();

    let adapters = OutboxRelayAdapters::connect(&config, &unreachable_pool()).unwrap();

    let direct = adapters.listen_pool.connect_options();
    assert_eq!((direct.get_host(), direct.get_port()), ("db-direct", 6432));
    assert_eq!(adapters.listen_pool.options().get_max_connections(), 1);
}

#[test]
fn only_production_needs_a_session_it_can_check() {
    let mut config = Config::from_args(valid()).unwrap();
    config.relay.pod_ip = Some("10.42.0.5".parse().unwrap());

    config.app_env = AppEnv::Prod;
    assert_eq!(
        session_guard(&config),
        SessionGuard::strict(config.relay.pod_ip)
    );
    config.app_env = AppEnv::Test;
    assert_eq!(
        session_guard(&config),
        SessionGuard::lenient(config.relay.pod_ip)
    );
}
