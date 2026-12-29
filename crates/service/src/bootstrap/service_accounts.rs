//! The wiring of the `ServiceAccount` tokens of the management API (Story 16.7, ADR 0036): the
//! client of the `TokenReview` API with its limits, and the repository that authenticates the
//! callers of IAM's own API.

use std::sync::Arc;
use std::time::Duration;

use iam_domain::{
    Credential, ReviewedServiceAccount, RevocationView, RouteReview, ServiceAccountReview,
    ServiceAccountTrust, TokenRejection, TokenRepository,
};
use iam_infrastructure::{
    KubernetesSettings, KubernetesTokenReviewer, PgRevocationView, ServiceAccountPorts,
    ServiceAccountTokenRepository,
};
use tokio::sync::Semaphore;

use super::{Adapters, BootstrapError};
use crate::config::Config;

/// How long one review may take, the wait for its turn included.
const REVIEW_TIMEOUT: Duration = Duration::from_secs(3);

/// The most reviews that run at once, so that a flood of forged tokens cannot flood the API
/// server.
const MAX_CONCURRENT_REVIEWS: usize = 4;

/// What the management API needs to accept the listed `ServiceAccounts`.
#[derive(Debug, Clone)]
pub struct ServiceAccountAdapters {
    /// The audience and the allow-list.
    pub trust: ServiceAccountTrust,
    /// Which routes each of these accounts may write.
    pub routes: Arc<RouteReview>,
    /// Asks the cluster about a token.
    pub review: Arc<dyn ServiceAccountReview>,
    /// The revocation state that every call checks.
    pub revocations: Arc<dyn RevocationView>,
}

/// The adapters of the configured trust; none when no account is trusted, and then no client of
/// the Kubernetes API is built.
///
/// # Errors
///
/// [`BootstrapError::ServiceAccounts`] when the client cannot be built: the pod has no usable
/// certificate authority of the API server.
pub(super) fn wire(
    config: &Config,
    settings: &KubernetesSettings,
    pool: &sqlx::PgPool,
) -> Result<Option<ServiceAccountAdapters>, BootstrapError> {
    let Some(trust) = config.service_accounts.clone() else {
        return Ok(None);
    };
    let reviewer =
        KubernetesTokenReviewer::new(settings).map_err(BootstrapError::ServiceAccounts)?;
    Ok(Some(ServiceAccountAdapters {
        trust,
        routes: Arc::new(config.route_review.clone()),
        review: Arc::new(LimitedReview::new(Arc::new(reviewer), REVIEW_TIMEOUT)),
        revocations: Arc::new(PgRevocationView::new(pool.clone())),
    }))
}

/// The repository that authenticates the callers of IAM's own API: the one of User service
/// tokens, wrapped by the `ServiceAccount` one when accounts are trusted.
///
/// No other use of a token goes through the wrapper, so a `ServiceAccount` token is nowhere a
/// subject to decide about.
pub(super) fn caller_tokens(adapters: &Adapters, config: &Config) -> Arc<dyn TokenRepository> {
    let offline = Arc::clone(&adapters.tokens);
    let Some(accounts) = &adapters.service_accounts else {
        return offline;
    };
    Arc::new(ServiceAccountTokenRepository::new(
        ServiceAccountPorts {
            offline,
            review: Arc::clone(&accounts.review),
            revocations: Arc::clone(&accounts.revocations),
            clock: Arc::clone(&adapters.clock),
        },
        config.tokens.jwt.issuer.clone(),
        accounts.trust.clone(),
        config.tokens.callers.audience().to_owned(),
    ))
}

/// A review with a deadline and a bound on how many run at once.
#[derive(Debug)]
struct LimitedReview {
    inner: Arc<dyn ServiceAccountReview>,
    permits: Semaphore,
    timeout: Duration,
}

impl LimitedReview {
    fn new(inner: Arc<dyn ServiceAccountReview>, timeout: Duration) -> Self {
        Self {
            inner,
            permits: Semaphore::new(MAX_CONCURRENT_REVIEWS),
            timeout,
        }
    }

    async fn in_turn(
        &self,
        credential: &Credential,
        audience: &str,
    ) -> Result<ReviewedServiceAccount, TokenRejection> {
        // log-policy: the semaphore is never closed, so there is no error to log
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_closed| TokenRejection::Unavailable)?;
        self.inner.review(credential, audience).await
    }
}

#[async_trait::async_trait]
impl ServiceAccountReview for LimitedReview {
    async fn review(
        &self,
        credential: &Credential,
        audience: &str,
    ) -> Result<ReviewedServiceAccount, TokenRejection> {
        tokio::time::timeout(self.timeout, self.in_turn(credential, audience))
            .await
            .unwrap_or_else(|_elapsed| {
                tracing::warn!("the review of a ServiceAccount token took too long");
                Err(TokenRejection::Unavailable)
            })
    }
}

#[cfg(test)]
mod tests;
