//! The Sync-Fence wiring of `iam-control` (Story 13.4): the pod list of the configured discovery,
//! the long poll of the pods' internal listeners and the coordinator over both.

use std::sync::Arc;

use iam_application::{
    SyncFenceCoordinator, SyncFencePorts, SyncFenceSettings as CoordinatorSettings,
};
use iam_domain::{AppliedPoller, BootClock, GatewayPod, PodListError, PodLister};
use iam_infrastructure::kubernetes::pods::GATEWAY_INTERNAL_PORT;
use iam_infrastructure::{
    HyperAppliedPoller, KubernetesPodLister, KubernetesSettings, KubernetesSetupError,
    LinuxBootClock,
};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

use super::BootstrapError;
use crate::config::{AppEnv, Config, PodDiscovery};

/// The coordinator and the boot clock that `t_ack` is read on.
pub(super) type Fence = (Arc<SyncFenceCoordinator>, Arc<dyn BootClock>);

/// The coordinator over the configured pod discovery, and the boot clock that `t_ack` and the
/// bound are counted on.
///
/// # Errors
///
/// [`BootstrapError::PodDiscovery`] when the Kubernetes API client cannot be built in `prod`: the
/// pod has no usable service account certificate authority, or the namespace or label is
/// unusable. Outside `prod` a process that runs outside a cluster still starts, and a write in
/// `propagated` mode then stays unconfirmed.
pub(super) fn coordinator(config: &Config) -> Result<Fence, BootstrapError> {
    let settings = &config.sync_fence;
    let clock: Arc<dyn BootClock> = Arc::new(LinuxBootClock);
    let poller: Arc<dyn AppliedPoller> = Arc::new(HyperAppliedPoller::new());
    let coordinator = Arc::new(SyncFenceCoordinator::new(
        SyncFencePorts {
            pods: pod_lister(&settings.discovery, config.app_env)?,
            poller,
            clock: Arc::clone(&clock),
        },
        CoordinatorSettings {
            hard_bound: settings.hard_bound,
            margin: settings.margin,
        },
    ));
    Ok((coordinator, clock))
}

/// The pod list of `discovery`.
fn pod_lister(
    discovery: &PodDiscovery,
    app_env: AppEnv,
) -> Result<Arc<dyn PodLister>, BootstrapError> {
    match discovery {
        PodDiscovery::Static(lister) => Ok(Arc::new(lister.clone())),
        PodDiscovery::Kubernetes {
            namespace,
            fleet_label,
        } => kubernetes(
            &KubernetesSettings::in_cluster(),
            namespace,
            fleet_label,
            app_env,
        ),
    }
}

/// The pod list of the Kubernetes API; outside a cluster, `dev` and `test` get a list that fails
/// and `prod` does not start.
fn kubernetes(
    settings: &KubernetesSettings,
    namespace: &str,
    fleet_label: &str,
    app_env: AppEnv,
) -> Result<Arc<dyn PodLister>, BootstrapError> {
    match KubernetesPodLister::new(settings, namespace, fleet_label, GATEWAY_INTERNAL_PORT) {
        Ok(lister) => Ok(Arc::new(lister)),
        Err(error) => outside_cluster(error, app_env),
    }
}

/// What a process that cannot reach a cluster gets: in `prod` the error, elsewhere a list that
/// fails.
fn outside_cluster(
    error: KubernetesSetupError,
    app_env: AppEnv,
) -> Result<Arc<dyn PodLister>, BootstrapError> {
    if app_env == AppEnv::Prod {
        return Err(error.into());
    }
    let failure =
        DependencyFailure::caused_by("kubernetes.connect", Dependency::Kubernetes, &error)
            .or_kind(ErrorKind::Unavailable);
    log_failure!(
        WARN,
        failure,
        "the Kubernetes pod list is unavailable outside a cluster"
    );
    Ok(Arc::new(OutsideCluster))
}

/// The pod list of a process that runs outside a cluster in `dev` or `test`: it lists nothing
/// and fails, so a write in `propagated` mode stays unconfirmed instead of claiming `complete`.
#[derive(Debug, Clone, Copy)]
struct OutsideCluster;

#[async_trait::async_trait]
impl PodLister for OutsideCluster {
    async fn list(&self) -> Result<Vec<GatewayPod>, PodListError> {
        Err(PodListError(
            "the process runs outside a Kubernetes cluster".into(),
        ))
    }
}

#[cfg(test)]
mod tests;
