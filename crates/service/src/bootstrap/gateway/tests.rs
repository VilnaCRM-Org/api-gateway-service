use std::path::PathBuf;

use iam_domain::{
    LogEpoch, PolicyState, PolicyVersion, StateKey, StateRecordCodec as _, UpstreamState,
};
use iam_infrastructure::{
    JsonStateRecordCodec, MatchitRouteTableCompiler, PUBLISH_INTERVAL, PolicySnapshotBuilder,
    RawEntry, Sha256PolicyDigest, SnapshotPorts,
};
use test_support::access_token::DEVELOPMENT_PUBLIC_KEYS_FILE;
use test_support::boot_clock::FakeBootClock;
use test_support::endpoint_watch::DEVELOPMENT_ENDPOINTS_FILE;
use test_support::seed::TestRng;
use tokio::sync::watch;

use super::*;
use crate::cli::GatewayArgs;

fn config() -> GatewayConfig {
    let mut args = GatewayArgs::default();
    args.service.app_env = Some("test".to_owned());
    args.service.tokens.public_keys_file = Some(DEVELOPMENT_PUBLIC_KEYS_FILE.to_owned());
    args.service.kafka.bootstrap_servers = Some("localhost:9092".to_owned());
    args.service.kafka.security_protocol = Some("PLAINTEXT".to_owned());
    args.upstream_discovery = Some("static".to_owned());
    args.upstream_static_endpoints_file = Some(DEVELOPMENT_ENDPOINTS_FILE.to_owned());
    GatewayConfig::from_args(&args).unwrap()
}

#[test]
fn the_adapters_need_no_database_and_draw_from_the_operating_system() {
    let adapters = GatewayAdapters::from_config(&config()).unwrap();

    let first = adapters.rng.next_u64();
    let second = adapters.rng.next_u64();

    assert_ne!(first, second);
    assert!(format!("{adapters:?}").starts_with("GatewayAdapters"));
}

#[test]
fn a_parsed_key_set_is_recorded_in_the_status_the_probes_read() {
    let adapters = GatewayAdapters::from_config(&config()).unwrap();

    assert!(adapters.policy.status.are_keys_parsed());
    assert!(!adapters.policy.status.is_bootstrapped());
}

#[test]
fn a_key_file_that_cannot_be_parsed_fails_the_start() {
    let mut config = config();
    config.tokens.public_keys_file = PathBuf::from("/nonexistent/keys.pem");

    assert!(GatewayAdapters::from_config(&config).is_err());
}

#[tokio::test]
async fn the_endpoint_watcher_runs_for_the_services_of_the_static_file() {
    let adapters = GatewayAdapters::from_config(&config()).unwrap();
    let (stop, stopping) = watch::channel(false);

    let tasks = start_tasks(&adapters, stopping);

    assert_eq!(tasks.len(), 1);
    // The development file names `iam-control` and the federation stub of the local stack.
    assert_eq!(adapters.endpoints.targets.len(), 2);
    stop.send_replace(true);
    assert_eq!(
        tasks.stop(Duration::from_secs(5)).await,
        crate::bootstrap::TaskStop::Drained
    );
}

#[tokio::test]
async fn the_watcher_publishes_the_endpoints_of_the_static_file() {
    let adapters = GatewayAdapters::from_config(&config()).unwrap();
    let (stop, stopping) = watch::channel(false);
    let mut view = adapters.endpoints.directory.view();
    let tasks = start_tasks(&adapters, stopping);

    assert!(view.changed().await);

    let target = adapters
        .endpoints
        .targets
        .iter()
        .find(|target| target.service == "iam-control")
        .unwrap();
    let endpoints = view.offered(target);
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints.first().unwrap().address(), "app");
    stop.send_replace(true);
    tasks.stop(Duration::from_secs(5)).await;
}

#[test]
fn a_static_file_without_services_starts_no_task() {
    let path =
        std::env::temp_dir().join(format!("gateway-no-services-{}.json", std::process::id()));
    std::fs::write(&path, "{}").unwrap();
    let mut config = config();
    config.endpoints.discovery = crate::config::UpstreamDiscovery::Static(path.clone());
    let adapters = GatewayAdapters::from_config(&config).unwrap();
    std::fs::remove_file(&path).unwrap_or_default();
    let (_stop, stopping) = watch::channel(false);

    let tasks = start_tasks(&adapters, stopping);

    assert!(tasks.is_empty());
}

#[test]
fn an_endpoint_file_that_cannot_be_used_fails_the_start() {
    let mut config = config();
    config.endpoints.discovery =
        crate::config::UpstreamDiscovery::Static(PathBuf::from("/nonexistent/endpoints.json"));

    let error = GatewayAdapters::from_config(&config).unwrap_err();

    assert!(matches!(error, GatewayAdapterError::Endpoints(_)));
}

/// Publishes a snapshot that holds the upstream `users` of the catalogue service `service`, and
/// returns its state.
fn publish_upstream(adapters: &GatewayAdapters, service: &str) -> UpstreamState {
    let state = UpstreamState::of(
        test_support::upstream::upstream(&mut TestRng::from_seed(5), "users", service).parts(),
    );
    let entry = RawEntry {
        key: StateKey::Upstream(state.name.clone()),
        version: PolicyVersion::new(1).unwrap(),
        payload: JsonStateRecordCodec
            .encode(&PolicyState::Upstream(state.clone()))
            .unwrap(),
    };
    let ports = SnapshotPorts {
        codec: Arc::new(JsonStateRecordCodec),
        digest: Arc::new(Sha256PolicyDigest),
        compiler: Arc::new(MatchitRouteTableCompiler),
        boot_clock: Arc::new(FakeBootClock::new()),
    };
    PolicySnapshotBuilder::new(ports, Arc::clone(&adapters.policy.cell), PUBLISH_INTERVAL)
        .rebuild(&[entry], PolicyVersion::new(1).unwrap(), LogEpoch::ZERO)
        .unwrap();
    state
}

#[test]
fn before_the_first_snapshot_no_upstream_names_a_service_to_watch() {
    let adapters = GatewayAdapters::from_config(&config()).unwrap();

    assert_eq!(policy_upstream_targets(&adapters.policy, true), Vec::new());
}

#[test]
fn the_service_of_each_upstream_of_the_published_policy_is_a_target() {
    let adapters = GatewayAdapters::from_config(&config()).unwrap();
    let state = publish_upstream(&adapters, "users");

    let targets = policy_upstream_targets(&adapters.policy, false);
    let with_canaries = policy_upstream_targets(&adapters.policy, true);

    let service = WatchTarget {
        namespace: state.settings.namespace().to_owned(),
        service: state.settings.service_name().to_owned(),
    };
    assert_eq!(targets, vec![service.clone()]);
    assert_eq!(with_canaries, vec![service.clone(), service.canary()]);
}

#[tokio::test]
async fn a_gateway_that_follows_the_policy_upstreams_runs_the_watcher_without_a_listed_target() {
    let mut adapters = GatewayAdapters::from_config(&config()).unwrap();
    adapters.endpoints.targets.clear();
    adapters.endpoints.follows_policy_upstreams = true;
    publish_upstream(&adapters, "users");
    let (stop, stopping) = watch::channel(false);

    let tasks = start_tasks(&adapters, stopping);

    assert_eq!(tasks.len(), 1);
    stop.send_replace(true);
    assert_eq!(
        tasks.stop(Duration::from_secs(5)).await,
        crate::bootstrap::TaskStop::Drained
    );
}
