//! The JSON of the Kubernetes `Pod` list and its mapping to gateway pods (FR-76).

use iam_domain::{ContainerState, GatewayPod};
use serde::Deserialize;

use super::wire::null_as_default;

/// The names of the gateway container in a gateway pod: the chart names it after the workload, and
/// the manifests under `deploy/kubernetes/` name it `gateway`.
const GATEWAY_CONTAINERS: [&str; 2] = ["iam-gateway", "gateway"];

#[derive(Debug, Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Default, Deserialize)]
struct State {
    running: Option<serde_json::Value>,
    terminated: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ContainerStatus {
    #[serde(default)]
    name: String,
    #[serde(default)]
    state: State,
}

#[derive(Debug, Default, Deserialize)]
struct Status {
    #[serde(default)]
    phase: String,
    #[serde(default, rename = "podIP")]
    pod_ip: Option<String>,
    #[serde(default, rename = "containerStatuses")]
    container_statuses: Vec<ContainerStatus>,
}

#[derive(Debug, Default, Deserialize)]
struct WirePod {
    #[serde(default)]
    metadata: Metadata,
    #[serde(default)]
    status: Status,
}

#[derive(Debug, Deserialize)]
struct WireList {
    #[serde(default, deserialize_with = "null_as_default")]
    items: Vec<WirePod>,
}

/// The gateway pods in the body of a pod list, each reachable at `port` of its IP.
pub(super) fn parse_list(body: &[u8], port: u16) -> Result<Vec<GatewayPod>, serde_json::Error> {
    let list: WireList = serde_json::from_slice(body)?;
    Ok(list
        .items
        .into_iter()
        .map(|pod| {
            let state = gateway_state(&pod.status);
            GatewayPod::new(
                pod.metadata.name,
                pod.status.pod_ip.filter(|ip| !ip.is_empty()),
                port,
                state,
            )
        })
        .collect())
}

/// The state of the gateway container: a pod that finished (`Succeeded`, `Failed`) has none
/// running, a pod that is not `Running` yet and has no status for the container has not started it,
/// and a Terminating pod whose container still runs stays running because it still serves
/// keep-alive traffic. A `Running` pod in which no container has a known name counts as running,
/// so that a renamed container makes a revocation wait and never skip the pod.
fn gateway_state(status: &Status) -> ContainerState {
    if matches!(status.phase.as_str(), "Succeeded" | "Failed") {
        return ContainerState::Terminated;
    }
    let Some(container) = status
        .container_statuses
        .iter()
        .find(|container| GATEWAY_CONTAINERS.contains(&container.name.as_str()))
    else {
        return if status.phase == "Running" {
            ContainerState::Running
        } else {
            ContainerState::NotStarted
        };
    };
    if container.state.running.is_some() {
        ContainerState::Running
    } else if container.state.terminated.is_some() {
        ContainerState::Terminated
    } else {
        ContainerState::NotStarted
    }
}

#[cfg(test)]
mod tests;
