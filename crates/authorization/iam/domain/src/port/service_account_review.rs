//! The port that asks the cluster whether a `ServiceAccount` token is genuine (ADR 0036).

use crate::value_object::credential::Credential;
use crate::value_object::token_rejection::TokenRejection;

/// What the cluster says about a token that it accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedServiceAccount {
    /// The user name of the account.
    pub username: String,
    /// The audiences, of those asked for, that the token is valid for.
    pub audiences: Vec<String>,
    /// Whether the token is bound to a pod, so that it ends with the pod.
    pub pod_bound: bool,
}

/// Reviews a `ServiceAccount` token through the cluster that issued it.
#[async_trait::async_trait]
pub trait ServiceAccountReview: std::fmt::Debug + Send + Sync {
    /// The account that `credential` proves, reviewed for `audience`.
    ///
    /// # Errors
    ///
    /// [`TokenRejection::Invalid`] when the cluster does not accept the token and
    /// [`TokenRejection::Unavailable`] when the review could not be made; an implementation never
    /// answers an account that the cluster did not confirm.
    async fn review(
        &self,
        credential: &Credential,
        audience: &str,
    ) -> Result<ReviewedServiceAccount, TokenRejection>;
}
