//! Endpoint discovery adapters (FR-87).
//!
//! `KubernetesEndpointWatch` follows the `EndpointSlices` of a Service through the Kubernetes API,
//! and `StaticEndpointWatch` reads a file for compose and the end-to-end suite.
//!
//! `KubernetesPodLister` lists the gateway pods for Sync-Fence (FR-76).
//!
//! The Kubernetes adapter uses a plain hyper client with the `ServiceAccount` token and the
//! in-cluster CA, and sends only `get`, `list` and `watch` requests on `endpointslices`, which is
//! all that its read-only RBAC role grants.
//!
//! `KubernetesTokenReviewer` asks the cluster about the `ServiceAccount` tokens of the callers of
//! the management API (ADR 0036); its only right is `create` on `tokenreviews`.

mod pod_wire;
pub mod pods;
pub mod static_endpoints;
pub mod token_review;
pub mod watch;
mod wire;

pub use pods::KubernetesPodLister;
pub use static_endpoints::{StaticEndpointWatch, StaticEndpointsError};
pub use token_review::KubernetesTokenReviewer;
pub use watch::{KubernetesEndpointWatch, KubernetesSettings, KubernetesSetupError};
