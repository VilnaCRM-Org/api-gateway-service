//! The adapters of Sync-Fence (FR-75, FR-76): the static pod list, the long poll of a pod's
//! internal listener, and (in [`crate::kubernetes`]) the pod list of the Kubernetes API.

pub mod applied_client;
pub mod static_pods;

pub use applied_client::HyperAppliedPoller;
pub use static_pods::{StaticPodLister, StaticPodsError};
