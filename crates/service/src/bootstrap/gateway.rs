//! The composition of the data plane (`service gateway`): its adapters, its task set and its three
//! routers (ADR 0015).
//!
//! The gateway never opens a PostgreSQL pool: [`GatewayAdapters`] holds only the ports the data
//! plane needs, none of which touches a database.

use std::sync::Arc;
use std::time::Duration;

use iam_application::{EndpointWatcher, TargetFeed, WatcherSettings};
use iam_domain::{PolicyView as _, Rng, WatchTarget};
use iam_infrastructure::{JwtKeyFileError, JwtKeySet, SeededRng};
use shared_domain::Clock;
use shared_infrastructure::clock::SystemClock;
use tokio::sync::watch;

use self::access_log::AccessLogAdapters;
use self::endpoints::{EndpointAdapters, EndpointSetupError};
use self::policy::PolicyAdapters;
use self::readiness::ReadinessAdapters;
use super::{TaskMode, TaskSupervisor};
use crate::config::GatewayConfig;

pub mod access_log;
pub mod apply_thread;
pub mod compression;
pub mod decision;
pub mod docs;
pub mod drain;
pub mod edge;
pub mod endpoints;
pub mod federated_plan_cache;
pub mod freshness;
pub mod graphql_ws;
pub mod internal;
pub mod listener;
pub mod metrics;
pub mod pipeline;
pub mod policy;
pub mod probe;
pub mod readiness;
pub mod router_readiness;
pub mod shedding;
pub mod streams;
pub mod supergraph_file;
pub mod test_traffic;
pub mod upstream;

/// Every driven port of the gateway.
pub struct GatewayAdapters {
    /// Source of every random draw of the data plane.
    pub rng: Arc<dyn Rng>,
    /// The wall clock.
    pub clock: Arc<dyn Clock>,
    /// The public keys that verify access tokens, parsed at start.
    pub keys: JwtKeySet,
    /// The discovery of the upstream endpoints and the zone of this pod.
    pub endpoints: EndpointAdapters,
    /// The reads of the state topic and the published snapshot.
    pub policy: PolicyAdapters,
    /// The recorder of the access log and the thread that writes it.
    pub access_log: AccessLogAdapters,
}

/// The adapters of the gateway cannot be wired.
#[derive(Debug, thiserror::Error)]
pub enum GatewayAdapterError {
    /// The key file cannot be read or parsed.
    #[error(transparent)]
    Keys(#[from] JwtKeyFileError),
    /// The endpoint discovery cannot be set up.
    #[error(transparent)]
    Endpoints(#[from] EndpointSetupError),
    /// The thread of the access log writer cannot be started.
    #[error("the access log writer cannot be started")]
    AccessLog(#[source] std::io::Error),
}

impl GatewayAdapters {
    /// Wires the production adapters: the random source is seeded from the operating system, the
    /// key file is parsed now, so that a gateway that cannot verify a token does not start, and the
    /// endpoint discovery is set up the same way.
    ///
    /// # Errors
    ///
    /// Returns the error of reading or parsing `JWT_PUBLIC_KEYS_FILE` or of setting up the
    /// endpoint discovery.
    pub fn from_config(config: &GatewayConfig) -> Result<Self, GatewayAdapterError> {
        let keys = JwtKeySet::load(&config.tokens.public_keys_file)?;
        let endpoints = EndpointAdapters::from_config(config)?;
        let rng: Arc<dyn Rng> = Arc::new(SeededRng::from_os());
        let readiness = ReadinessAdapters::from_config(
            config,
            &endpoints.directory,
            endpoints::peers_target(config),
            Arc::clone(&rng),
        );
        let policy = PolicyAdapters::from_config(config).comparing(readiness);
        policy.status.mark_keys_parsed();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let access_log = AccessLogAdapters::to_production(
            &config.access_log,
            &config.audit_lane,
            config.app_env,
            Arc::clone(&rng),
            Arc::clone(&clock),
        )
        .map_err(GatewayAdapterError::AccessLog)?;
        Ok(Self {
            rng,
            clock,
            keys,
            endpoints,
            policy,
            access_log,
        })
    }
}

impl std::fmt::Debug for GatewayAdapters {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatewayAdapters")
            .field("rng", &self.rng)
            .field("clock", &self.clock)
            .field("endpoints", &self.endpoints)
            .field("policy", &self.policy)
            .field("access_log", &self.access_log)
            .finish_non_exhaustive()
    }
}

/// How often the upstreams of the published policy are read for Services that are not watched yet.
const UPSTREAM_DISCOVERY_INTERVAL: Duration = Duration::from_secs(1);

/// The Services of the upstreams of the policy that is published now, none before the first
/// snapshot. With `canaries` also the Service of the new version of each.
fn policy_upstream_targets(policy: &PolicyAdapters, canaries: bool) -> Vec<WatchTarget> {
    policy
        .cell
        .current()
        .map(|snapshot| {
            snapshot
                .upstreams()
                .into_iter()
                .flat_map(|upstream| {
                    let service = WatchTarget {
                        namespace: upstream.settings.namespace().to_owned(),
                        service: upstream.settings.service_name().to_owned(),
                    };
                    let canary = canaries.then(|| service.canary());
                    [Some(service), canary].into_iter().flatten()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The per-replica tasks of the gateway.
///
/// It starts the `EndpointWatcher`, when there is a Service to watch. Under `kubernetes` discovery
/// the watcher also follows the Service of every upstream of the policy as the upstreams appear,
/// since no other component adds them to the watched set.
///
/// `shutdown` is the stop flag of the service: tasks end when it is set.
#[must_use]
pub fn start_tasks(adapters: &GatewayAdapters, shutdown: watch::Receiver<bool>) -> TaskSupervisor {
    let mut supervisor = TaskSupervisor::new(TaskMode::Serve, shutdown);
    let endpoints = &adapters.endpoints;
    if !endpoints.targets.is_empty() || endpoints.follows_policy_upstreams {
        let mut watcher = EndpointWatcher::new(
            Arc::clone(&endpoints.watch),
            Arc::clone(&endpoints.directory),
            endpoints.targets.clone(),
            WatcherSettings::default(),
        );
        if endpoints.follows_policy_upstreams {
            let policy = adapters.policy.clone();
            let canaries = endpoints.follows_canaries;
            let feed: TargetFeed = Arc::new(move || policy_upstream_targets(&policy, canaries));
            watcher = watcher.discovering(feed, UPSTREAM_DISCOVERY_INTERVAL);
        }
        supervisor.spawn(EndpointWatcher::name(), move |stopping| {
            watcher.run(stopping)
        });
    }
    supervisor
}

#[cfg(test)]
mod tests;
