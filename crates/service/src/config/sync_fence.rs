//! The settings of Sync-Fence in `iam-control` (Story 13.4, FR-75, FR-76): `SYNC_FENCE_MARGIN`,
//! `SYNC_FENCE_POD_DISCOVERY`, `SYNC_FENCE_STATIC_PODS`, `GATEWAY_NAMESPACE`,
//! `GATEWAY_FLEET_LABEL` and the `FRESHNESS_HARD_BOUND` of the control plane.

use std::time::Duration;

use iam_infrastructure::StaticPodLister;

use super::{Collector, Parsed, ServeArgs, hard_bound_value, positive_duration};

/// The `SYNC_FENCE_MARGIN` of a configuration that does not set it.
pub const DEFAULT_SYNC_FENCE_MARGIN: Duration = Duration::from_millis(500);

/// The longest accepted `SYNC_FENCE_MARGIN`.
const MAX_SYNC_FENCE_MARGIN: Duration = Duration::from_secs(30);

/// The `GATEWAY_NAMESPACE` of a configuration that does not set it.
pub const DEFAULT_GATEWAY_NAMESPACE: &str = "iam";

/// The `GATEWAY_FLEET_LABEL` of a configuration that does not set it: every gateway Deployment and
/// `ReplicaSet` carries it, canary and blue/green included.
pub const DEFAULT_GATEWAY_FLEET_LABEL: &str = "app.kubernetes.io/part-of=iam-gateway";

/// How the coordinator finds the gateway pods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PodDiscovery {
    /// The pods of the fleet label in one namespace, listed through the Kubernetes API.
    Kubernetes {
        /// `GATEWAY_NAMESPACE`.
        namespace: String,
        /// `GATEWAY_FLEET_LABEL`, written `key=value`.
        fleet_label: String,
    },
    /// The pods of `SYNC_FENCE_STATIC_PODS`, for compose and the end-to-end suite.
    Static(StaticPodLister),
}

/// What the Sync-Fence coordinator of `iam-control` is configured with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncFenceSettings {
    /// `SYNC_FENCE_MARGIN`: added to the hard bound to give the `bounded` instant.
    pub margin: Duration,
    /// `FRESHNESS_HARD_BOUND`: the `T_hard` of `iam-control`, which the coordinator raises to the
    /// highest one a gateway pod reports.
    pub hard_bound: Duration,
    /// `SYNC_FENCE_POD_DISCOVERY` with the settings of the chosen adapter.
    pub discovery: PodDiscovery,
}

/// `SYNC_FENCE_MARGIN` (default `500ms`, at most 30 seconds), `FRESHNESS_HARD_BOUND` (3 to 30
/// seconds, `15s` by default), and the pod discovery: `kubernetes` (the default) with
/// `GATEWAY_NAMESPACE` and `GATEWAY_FLEET_LABEL`, or `static`, which requires
/// `SYNC_FENCE_STATIC_PODS`.
///
/// `None` when a problem was reported.
pub(super) fn sync_fence_settings(
    collector: &mut Collector,
    args: &ServeArgs,
) -> Option<SyncFenceSettings> {
    let raw = &args.sync_fence;
    let margin = collector.collect("SYNC_FENCE_MARGIN", margin(raw.margin.as_deref()));
    let hard_bound = collector.collect(
        "FRESHNESS_HARD_BOUND",
        hard_bound_value(raw.hard_bound.as_deref()),
    );
    let discovery = discovery(collector, raw);
    Some(SyncFenceSettings {
        margin: margin?,
        hard_bound: hard_bound?,
        discovery: discovery?,
    })
}

/// `SYNC_FENCE_MARGIN`: a positive duration of at most 30 seconds.
fn margin(raw: Option<&str>) -> Parsed<Duration> {
    let value = positive_duration(raw, DEFAULT_SYNC_FENCE_MARGIN)
        .map_err(|_reason| "must be a positive duration such as 500ms or 1s".to_owned())?;
    if value <= MAX_SYNC_FENCE_MARGIN {
        Ok(value)
    } else {
        Err("must be at most 30s".to_owned())
    }
}

/// `SYNC_FENCE_POD_DISCOVERY` and the variables of the adapter it names.
fn discovery(collector: &mut Collector, raw: &crate::cli::SyncFenceArgs) -> Option<PodDiscovery> {
    match raw.pod_discovery.as_deref().unwrap_or("kubernetes") {
        "kubernetes" => kubernetes(collector, raw),
        "static" => collector
            .collect(
                "SYNC_FENCE_STATIC_PODS",
                static_pods(raw.static_pods.as_deref()),
            )
            .map(PodDiscovery::Static),
        _other => collector.reject(
            "SYNC_FENCE_POD_DISCOVERY",
            "must be `kubernetes` or `static`",
        ),
    }
}

/// `GATEWAY_NAMESPACE` and `GATEWAY_FLEET_LABEL`.
fn kubernetes(collector: &mut Collector, raw: &crate::cli::SyncFenceArgs) -> Option<PodDiscovery> {
    let namespace = collector.collect(
        "GATEWAY_NAMESPACE",
        namespace(
            raw.namespace
                .as_deref()
                .unwrap_or(DEFAULT_GATEWAY_NAMESPACE),
        ),
    );
    let fleet_label = collector.collect(
        "GATEWAY_FLEET_LABEL",
        fleet_label(
            raw.fleet_label
                .as_deref()
                .unwrap_or(DEFAULT_GATEWAY_FLEET_LABEL),
        ),
    );
    Some(PodDiscovery::Kubernetes {
        namespace: namespace?,
        fleet_label: fleet_label?,
    })
}

/// `SYNC_FENCE_STATIC_PODS`: required with static discovery, `name=host:port` entries.
fn static_pods(raw: Option<&str>) -> Parsed<StaticPodLister> {
    let text = raw
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| "is required when SYNC_FENCE_POD_DISCOVERY is static".to_owned())?;
    StaticPodLister::parse(text).map_err(|error| format!("{error}; use name=host:port entries"))
}

/// `GATEWAY_NAMESPACE`: a lower-case DNS name.
fn namespace(raw: &str) -> Parsed<String> {
    let valid = !raw.is_empty()
        && raw.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.')
        });
    if valid {
        Ok(raw.to_owned())
    } else {
        Err("must be a Kubernetes namespace name such as iam".to_owned())
    }
}

/// `GATEWAY_FLEET_LABEL`: `key=value`, with a key that may hold one `/` and a value that holds
/// none.
fn fleet_label(raw: &str) -> Parsed<String> {
    let reason =
        "must be a label selector `key=value`, such as app.kubernetes.io/part-of=iam-gateway";
    let (key, value) = raw.split_once('=').ok_or_else(|| reason.to_owned())?;
    let safe = |text: &str| {
        !text.is_empty()
            && text.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/')
            })
    };
    if safe(key) && safe(value) && !value.contains('/') {
        Ok(raw.to_owned())
    } else {
        Err(reason.to_owned())
    }
}

#[cfg(test)]
mod tests;
