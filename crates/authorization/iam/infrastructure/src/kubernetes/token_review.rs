//! `KubernetesTokenReviewer`: the `ServiceAccountReview` adapter over the `TokenReview` API
//! (Story 16.7, ADR 0036).
//!
//! It sends one kind of request, `create` on `tokenreviews.authentication.k8s.io`, which is the
//! only cluster-scoped right of `iam-control`. The token travels in the body of that request and
//! nowhere else: no error, log entry or `Debug` output holds it.

use std::path::PathBuf;

use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use iam_domain::{Credential, ReviewedServiceAccount, ServiceAccountReview, TokenRejection};
use serde::{Deserialize, Serialize};
use shared_domain::BoxError;
use shared_logging::{Dependency, DependencyFailure, log_failure};

use super::watch::{Connector, KubernetesSettings, KubernetesSetupError, tls_config};

/// The path of the `TokenReview` API.
const PATH: &str = "/apis/authentication.k8s.io/v1/tokenreviews";

/// The API group version of a review.
const API_VERSION: &str = "authentication.k8s.io/v1";

/// The largest answer that is read; a review is a few kilobytes.
const MAX_BODY: usize = 256 * 1024;

/// The extra field that names the pod a token is bound to.
const POD_NAME: &str = "authentication.kubernetes.io/pod-name";

/// A review as it is sent.
#[derive(Serialize)]
struct ReviewRequest<'review> {
    #[serde(rename = "apiVersion")]
    api_version: &'static str,
    kind: &'static str,
    spec: ReviewSpec<'review>,
}

#[derive(Serialize)]
struct ReviewSpec<'review> {
    token: &'review str,
    audiences: [&'review str; 1],
}

/// The part of the answer that is read.
#[derive(Deserialize)]
struct ReviewAnswer {
    status: ReviewStatus,
}

/// The status of a review; the API leaves out what is empty, so an absent `authenticated` is a
/// refusal.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ReviewStatus {
    authenticated: bool,
    audiences: Vec<String>,
    user: ReviewUser,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ReviewUser {
    username: String,
    extra: std::collections::HashMap<String, Vec<String>>,
}

/// Reviews tokens through the Kubernetes API.
pub struct KubernetesTokenReviewer {
    client: Client<Connector, Full<Bytes>>,
    url: Uri,
    token_file: Option<PathBuf>,
}

impl std::fmt::Debug for KubernetesTokenReviewer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KubernetesTokenReviewer")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl KubernetesTokenReviewer {
    /// A reviewer that authenticates with the pod's own token of `settings`.
    ///
    /// # Errors
    ///
    /// [`KubernetesSetupError`] when the API base is not an HTTP URL, the authority file is
    /// unusable or the TLS configuration is invalid.
    pub fn new(settings: &KubernetesSettings) -> Result<Self, KubernetesSetupError> {
        let api_base = settings.api_base.trim_end_matches('/');
        if !(api_base.starts_with("https://") || api_base.starts_with("http://")) {
            return Err(KubernetesSetupError::ApiBase);
        }
        let url = format!("{api_base}{PATH}")
            .parse()
            .map_err(|_error| KubernetesSetupError::ApiBase)?;
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config(settings.ca_file.as_deref())?)
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            url,
            token_file: settings.token_file.clone(),
        })
    }

    /// The request that reviews `credential` for `audience`.
    fn request(
        &self,
        credential: &Credential,
        audience: &str,
    ) -> Result<Request<Full<Bytes>>, BoxError> {
        let body = serde_json::to_vec(&ReviewRequest {
            api_version: API_VERSION,
            kind: "TokenReview",
            spec: ReviewSpec {
                token: credential.expose(),
                audiences: [audience],
            },
        })?;
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(self.url.clone())
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json");
        if let Some(path) = &self.token_file {
            let token = std::fs::read_to_string(path)?;
            builder = builder.header(AUTHORIZATION, format!("Bearer {}", token.trim()));
        }
        Ok(builder.body(Full::new(Bytes::from(body)))?)
    }

    /// The status that the API answers.
    async fn ask(&self, credential: &Credential, audience: &str) -> Result<ReviewStatus, BoxError> {
        let response = self
            .client
            .request(self.request(credential, audience)?)
            .await?;
        let status = response.status();
        if status != StatusCode::CREATED && status != StatusCode::OK {
            return Err(format!("the Kubernetes API answered {status}").into());
        }
        let body = Limited::new(response.into_body(), MAX_BODY)
            .collect()
            .await?
            .to_bytes();
        // The text of a parser error could quote the answer, so it is not kept.
        serde_json::from_slice::<ReviewAnswer>(&body)
            .map(|answer| answer.status)
            .map_err(|_error| "the answer of the Kubernetes API is no TokenReview".into())
    }
}

#[async_trait::async_trait]
impl ServiceAccountReview for KubernetesTokenReviewer {
    async fn review(
        &self,
        credential: &Credential,
        audience: &str,
    ) -> Result<ReviewedServiceAccount, TokenRejection> {
        let status = self.ask(credential, audience).await.map_err(|error| {
            let failure = DependencyFailure::caused_by(
                "kubernetes.review_token",
                Dependency::Kubernetes,
                error.as_ref(),
            );
            log_failure!(
                WARN,
                failure,
                "a ServiceAccount token could not be reviewed"
            );
            TokenRejection::Unavailable
        })?;
        if !status.authenticated {
            return Err(TokenRejection::Invalid);
        }
        let pod_bound = status
            .user
            .extra
            .get(POD_NAME)
            .is_some_and(|names| names.iter().any(|name| !name.is_empty()));
        Ok(ReviewedServiceAccount {
            username: status.user.username,
            audiences: status.audiences,
            pod_bound,
        })
    }
}

#[cfg(test)]
mod tests;
