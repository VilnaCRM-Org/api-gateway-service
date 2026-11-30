//! `StaticPodLister`: the `PodLister` adapter over `SYNC_FENCE_STATIC_PODS`, for compose and the
//! end-to-end suite (FR-76).
//!
//! The setting is a comma-separated list of `name=host:port` entries; the name may be left out,
//! and then the pod is named after its `host:port`. An IPv6 host is written in brackets. Every
//! listed pod counts as running: a static list has no container states.

use iam_domain::{ContainerState, GatewayPod, PodListError, PodLister};

/// The setting cannot be used as a pod list.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StaticPodsError {
    /// The setting lists no pod.
    #[error("the list holds no pod")]
    Empty,
    /// An entry is not `name=host:port` or `host:port`.
    #[error("the entry `{0}` is not `name=host:port` or `host:port`")]
    Entry(String),
}

/// Lists the pods that `SYNC_FENCE_STATIC_PODS` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticPodLister {
    pods: Vec<GatewayPod>,
}

impl StaticPodLister {
    /// The lister of the pods in `text`.
    ///
    /// # Errors
    ///
    /// [`StaticPodsError`] when the text lists no pod or an entry is malformed.
    pub fn parse(text: &str) -> Result<Self, StaticPodsError> {
        let pods = text
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(entry)
            .collect::<Result<Vec<_>, _>>()?;
        if pods.is_empty() {
            Err(StaticPodsError::Empty)
        } else {
            Ok(Self { pods })
        }
    }
}

/// The pod of one `name=host:port` or `host:port` entry.
fn entry(text: &str) -> Result<GatewayPod, StaticPodsError> {
    let malformed = || StaticPodsError::Entry(text.to_owned());
    let (name, endpoint) = text
        .split_once('=')
        .map_or((None, text), |(name, endpoint)| {
            (Some(name.trim()), endpoint)
        });
    let (host, port) = endpoint.trim().rsplit_once(':').ok_or_else(malformed)?;
    let host = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    let port: u16 = port.parse().map_err(|_invalid| malformed())?;
    let named = name.filter(|name| !name.is_empty());
    if host.is_empty() || port == 0 || (named.is_none() && name.is_some()) {
        return Err(malformed());
    }
    Ok(GatewayPod::new(
        named.map_or_else(|| endpoint.trim().to_owned(), str::to_owned),
        Some(host.to_owned()),
        port,
        ContainerState::Running,
    ))
}

#[async_trait::async_trait]
impl PodLister for StaticPodLister {
    async fn list(&self) -> Result<Vec<GatewayPod>, PodListError> {
        Ok(self.pods.clone())
    }
}

#[cfg(test)]
mod tests;
