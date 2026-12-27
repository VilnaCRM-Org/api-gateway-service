//! `KubernetesSecretReader`: reads one Secret by name through the Kubernetes API (Epic 16,
//! ADR 0041).
//!
//! It sends one kind of request, `get` on a named Secret, which is all that the Role of the platform
//! grants. The values are in the answer and nowhere else: no error or `Debug` output holds one.

use std::collections::HashMap;
use std::path::PathBuf;

use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde::Deserialize;
use shared_domain::BoxError;

use super::watch::{Connector, KubernetesSettings, KubernetesSetupError, tls_config};

/// The largest answer that is read: a Secret holds up to 1 MiB, which base64 makes a third longer.
const MAX_BODY: usize = 2 * 1024 * 1024;

/// The part of a Secret that is read.
#[derive(Deserialize)]
struct SecretAnswer {
    #[serde(default)]
    data: HashMap<String, String>,
}

/// Reads Secrets of one namespace.
pub struct KubernetesSecretReader {
    client: Client<Connector, Empty<Bytes>>,
    base: String,
    token_file: Option<PathBuf>,
}

impl std::fmt::Debug for KubernetesSecretReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KubernetesSecretReader")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl KubernetesSecretReader {
    /// A reader of `namespace` that authenticates with the pod's own token of `settings`.
    ///
    /// # Errors
    ///
    /// [`KubernetesSetupError`] when the API base is not an HTTP URL, the authority file is
    /// unusable or the TLS configuration is invalid.
    pub fn new(
        settings: &KubernetesSettings,
        namespace: &str,
    ) -> Result<Self, KubernetesSetupError> {
        let api_base = settings.api_base.trim_end_matches('/');
        if !(api_base.starts_with("https://") || api_base.starts_with("http://")) {
            return Err(KubernetesSetupError::ApiBase);
        }
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config(settings.ca_file.as_deref())?)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            base: format!("{api_base}/api/v1/namespaces/{namespace}/secrets"),
            token_file: settings.token_file.clone(),
        })
    }

    fn request(&self, name: &str) -> Result<Request<Empty<Bytes>>, BoxError> {
        let mut builder = Request::builder()
            .method(Method::GET)
            .uri(format!("{}/{name}", self.base))
            .header(ACCEPT, "application/json");
        if let Some(path) = &self.token_file {
            let token = std::fs::read_to_string(path)?;
            builder = builder.header(AUTHORIZATION, format!("Bearer {}", token.trim()));
        }
        Ok(builder.body(Empty::new())?)
    }

    /// The value of `key` in the Secret `name`, in base64 as the API sends it.
    ///
    /// # Errors
    ///
    /// What went wrong, without a value: the API cannot be reached or does not answer 200, or the
    /// Secret has no such key.
    pub async fn read(&self, name: &str, key: &str) -> Result<String, BoxError> {
        let response = self.client.request(self.request(name)?).await?;
        let status = response.status();
        if status != StatusCode::OK {
            return Err(format!("the Kubernetes API answered {status}").into());
        }
        let body = Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await?
            .to_bytes();
        // The text of a parser error could quote the answer, so it is not kept.
        let mut secret: SecretAnswer = serde_json::from_slice(&body)
            .map_err(|_error| "the answer of the Kubernetes API is no Secret")?;
        secret
            .data
            .remove(key)
            .ok_or_else(|| "the Secret has no such key".into())
    }
}

#[cfg(test)]
mod tests;
