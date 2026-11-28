//! `KubernetesPodLister`: the `PodLister` adapter over the Kubernetes API (FR-76).
//!
//! It lists the pods that carry the fleet label in one namespace as a consistent read: the request
//! has no `resourceVersion`, so the API server serves the list from a quorum read and never from
//! its watch cache. Pending and Terminating pods are listed with the state of their containers,
//! because a ready-only list would miss terminating pods that still serve keep-alive traffic. The
//! adapter sends only `get` and `list` requests on `pods` in that namespace, which is all its RBAC
//! role grants.

use std::path::PathBuf;

use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION};
use http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use iam_domain::{GatewayPod, PodListError, PodLister};
use shared_domain::BoxError;

use super::pod_wire;
use super::watch::{Connector, KubernetesSettings, KubernetesSetupError, dns_label, tls_config};

/// The port of the internal listener of a gateway pod.
pub const GATEWAY_INTERNAL_PORT: u16 = 9090;

/// The longest pod list that is read: a fleet of a few dozen pods is far below it.
const MAX_BODY: usize = 8 * 1024 * 1024;

/// Lists the gateway pods through the Kubernetes API.
pub struct KubernetesPodLister {
    client: Client<Connector, Empty<Bytes>>,
    url: Uri,
    token_file: Option<PathBuf>,
    port: u16,
}

impl std::fmt::Debug for KubernetesPodLister {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KubernetesPodLister")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl KubernetesPodLister {
    /// A lister of the pods of `namespace` that carry `fleet_label` (`key=value`), reaching the
    /// internal listener of each pod at `port`.
    ///
    /// # Errors
    ///
    /// [`KubernetesSetupError`] when the API base is not an HTTP URL, the authority file is
    /// unusable, the TLS configuration is invalid, or the namespace or label cannot be part of the
    /// request.
    pub fn new(
        settings: &KubernetesSettings,
        namespace: &str,
        fleet_label: &str,
        port: u16,
    ) -> Result<Self, KubernetesSetupError> {
        let api_base = settings.api_base.trim_end_matches('/');
        if !(api_base.starts_with("https://") || api_base.starts_with("http://")) {
            return Err(KubernetesSetupError::ApiBase);
        }
        let url =
            pods_url(api_base, namespace, fleet_label).ok_or(KubernetesSetupError::ApiBase)?;
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config(settings.ca_file.as_deref())?)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            url,
            token_file: settings.token_file.clone(),
            port,
        })
    }

    /// A `GET` request of the pod list with the bearer token, when there is one.
    fn request(&self) -> Result<Request<Empty<Bytes>>, BoxError> {
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri(self.url.clone())
            .header(ACCEPT, "application/json");
        if let Some(path) = &self.token_file {
            let token = std::fs::read_to_string(path)?;
            builder = builder.header(AUTHORIZATION, format!("Bearer {}", token.trim()));
        }
        Ok(builder.body(Empty::new())?)
    }

    async fn fetch(&self) -> Result<Vec<GatewayPod>, BoxError> {
        let response = self.client.request(self.request()?).await?;
        if response.status() != StatusCode::OK {
            return Err(format!("the Kubernetes API answered {}", response.status()).into());
        }
        let body = Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await?
            .to_bytes();
        Ok(pod_wire::parse_list(&body, self.port)?)
    }
}

/// The URL of the pod list: `labelSelector` is the fleet label, and there is no `resourceVersion`.
/// None when the namespace is no DNS label or the label is no `key=value` of safe characters, so
/// that neither can add a path segment or a query parameter.
fn pods_url(api_base: &str, namespace: &str, fleet_label: &str) -> Option<Uri> {
    let namespace = dns_label(namespace).ok()?;
    let (key, value) = fleet_label.split_once('=')?;
    let safe = |text: &str| {
        !text.is_empty()
            && text.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/')
            })
    };
    if !safe(key) || !safe(value) || value.contains('/') {
        return None;
    }
    format!(
        "{api_base}/api/v1/namespaces/{namespace}/pods?labelSelector={}%3D{value}",
        key.replace('/', "%2F")
    )
    .parse()
    .ok()
}

#[async_trait::async_trait]
impl PodLister for KubernetesPodLister {
    async fn list(&self) -> Result<Vec<GatewayPod>, PodListError> {
        self.fetch().await.map_err(PodListError)
    }
}

#[cfg(test)]
mod tests;
