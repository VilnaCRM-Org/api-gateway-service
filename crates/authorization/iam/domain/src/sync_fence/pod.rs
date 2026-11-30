//! A gateway pod as the pod list shows it, and the counting rules of Sync-Fence.

use crate::endpoint::{EndpointConditions, EndpointParts, UpstreamEndpoint};

/// The state of the gateway container of a pod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerState {
    /// The container has not started: the pod is Pending, or its containers are still being
    /// created. Its bootstrap watermark is read after the write was acknowledged.
    NotStarted,
    /// The container runs (a Terminating pod whose container still runs belongs here, because it
    /// still serves keep-alive traffic).
    Running,
    /// The container has terminated and serves nothing.
    Terminated,
}

/// A gateway pod found by the fleet label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayPod {
    name: String,
    address: Option<String>,
    port: u16,
    gateway: ContainerState,
}

impl GatewayPod {
    /// A pod named `name` whose internal listener answers at `address` and `port`; `address` is
    /// none while the pod has no IP.
    #[must_use]
    pub const fn new(
        name: String,
        address: Option<String>,
        port: u16,
        gateway: ContainerState,
    ) -> Self {
        Self {
            name,
            address,
            port,
            gateway,
        }
    }

    /// The name of the pod.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The IP address or host name of the pod, none while it has none.
    #[must_use]
    pub fn address(&self) -> Option<&str> {
        self.address.as_deref()
    }

    /// The port of the internal listener.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// The state of the gateway container.
    #[must_use]
    pub const fn gateway(&self) -> ContainerState {
        self.gateway
    }

    /// The internal listener of the pod as an endpoint, none while the pod has no address.
    #[must_use]
    pub fn endpoint(&self) -> Option<UpstreamEndpoint> {
        let address = self.address.clone()?;
        Some(UpstreamEndpoint::new(EndpointParts {
            address,
            port: self.port,
            zone: None,
            pod: Some(self.name.clone()),
            conditions: EndpointConditions::healthy(),
        }))
    }

    /// Whether the pod must be polled: only a pod whose gateway container runs can still decide
    /// on old state. A pod with no started container and a pod whose gateway container has
    /// terminated count as complete without a poll.
    #[must_use]
    pub const fn needs_poll(&self) -> bool {
        matches!(self.gateway, ContainerState::Running)
    }
}

/// The pods of one listing split by the counting rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencePlan {
    to_poll: Vec<GatewayPod>,
    complete_without_poll: u32,
}

impl FencePlan {
    /// Splits `pods` into those to poll and the number that count as complete at once.
    #[must_use]
    pub fn of(pods: Vec<GatewayPod>) -> Self {
        let (to_poll, settled): (Vec<_>, Vec<_>) =
            pods.into_iter().partition(GatewayPod::needs_poll);
        Self {
            to_poll,
            complete_without_poll: u32::try_from(settled.len()).unwrap_or(u32::MAX),
        }
    }

    /// The pods that are polled.
    #[must_use]
    pub fn to_poll(&self) -> &[GatewayPod] {
        &self.to_poll
    }

    /// The number of pods that count as complete without a poll.
    #[must_use]
    pub const fn complete_without_poll(&self) -> u32 {
        self.complete_without_poll
    }
}
