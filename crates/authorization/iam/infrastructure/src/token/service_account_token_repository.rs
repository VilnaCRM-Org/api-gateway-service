//! [`TokenRepository`] of the management API that also accepts the `ServiceAccount` tokens of the
//! cluster (Story 16.7, ADR 0036).

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    AccessToken, AccessTokenParts, Credential, CredentialDigest, RevocationRule, RevocationView,
    ServiceAccountReview, ServiceAccountTrust, ServiceName, SubjectId, TokenId, TokenIdentity,
    TokenRejection, TokenRepository,
};
use jsonwebtoken::dangerous::insecure_decode;
use serde::Deserialize;
use shared_domain::Clock;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};

use super::caching_token_repository::digest;

/// The role of a service principal.
const ROLE_SERVICE: &str = "ROLE_SERVICE";

/// The largest number of memoized reviews.
const MEMO_CAPACITY: u64 = 1_000;

/// How long an accepted token is served without a new review: the longest time that the token of a
/// deleted pod stays usable.
pub const REVIEW_MEMO_TTL: Duration = Duration::from_secs(30);

/// How long a refused token is refused without a new review.
pub const REFUSAL_MEMO_TTL: Duration = Duration::from_secs(5);

/// The issuer claim, read before anything is verified and only to choose who verifies.
#[derive(Deserialize)]
struct IssuerClaim {
    iss: Option<String>,
}

/// The claims of a `ServiceAccount` token.
///
/// They are read before the review only to refuse; an identity is made of them only after the
/// cluster accepted the token, whose signature covers them.
#[derive(Deserialize)]
struct AccountClaims {
    aud: Vec<String>,
    sub: String,
    jti: String,
    iat: u64,
    exp: u64,
}

/// The outcome of a review and the instant until which it is served.
#[derive(Debug, Clone)]
struct Reviewed {
    outcome: Result<TokenIdentity, TokenRejection>,
    until: SystemTime,
}

/// What the repository is composed of.
#[derive(Debug, Clone)]
pub struct ServiceAccountPorts {
    /// Resolves the tokens of User service.
    pub offline: Arc<dyn TokenRepository>,
    /// Asks the cluster about a `ServiceAccount` token.
    pub review: Arc<dyn ServiceAccountReview>,
    /// The revocation state, checked on every call.
    pub revocations: Arc<dyn RevocationView>,
    /// The clock of the memo and of the expiry.
    pub clock: Arc<dyn Clock>,
}

/// Routes a bearer credential by its unverified issuer.
///
/// A token of `JWT_ISSUER`, and any text that is no token, goes to the offline repository. Every
/// other token must be a `ServiceAccount` token of the cluster: the account, the audience and the
/// expiry it claims are checked first, so that a foreign token never causes a request, then the
/// cluster reviews it. Whatever the claims say, a token is accepted only when the cluster
/// confirms it, for the audience, for the claimed account and bound to a pod.
#[derive(Debug)]
pub struct ServiceAccountTokenRepository {
    ports: ServiceAccountPorts,
    offline_issuer: String,
    trust: ServiceAccountTrust,
    caller_audience: String,
    memo: moka::future::Cache<CredentialDigest, Reviewed>,
}

impl ServiceAccountTokenRepository {
    /// A repository over `ports` that trusts the accounts of `trust`.
    ///
    /// `offline_issuer` is `JWT_ISSUER`. An accepted identity names `caller_audience`
    /// (`JWT_CALLER_AUDIENCE`), because the audience of the trust was checked for the same reason:
    /// the token was issued to call this API.
    #[must_use]
    pub fn new(
        ports: ServiceAccountPorts,
        offline_issuer: String,
        trust: ServiceAccountTrust,
        caller_audience: String,
    ) -> Self {
        Self {
            ports,
            offline_issuer,
            trust,
            caller_audience,
            memo: moka::future::Cache::builder()
                .max_capacity(MEMO_CAPACITY)
                .time_to_live(REVIEW_MEMO_TTL)
                .build(),
        }
    }

    /// Whether another issuer than User service issued the token, as far as it says.
    fn is_foreign(&self, credential: &Credential) -> bool {
        insecure_decode::<IssuerClaim>(credential.expose())
            .ok()
            .and_then(|token| token.claims.iss)
            .is_some_and(|issuer| issuer != self.offline_issuer)
    }

    async fn resolve_account(
        &self,
        credential: &Credential,
    ) -> Result<TokenIdentity, TokenRejection> {
        let identity = self.memoized(credential).await?;
        let status = self
            .ports
            .revocations
            .status(&identity)
            .await
            .map_err(|error| {
                let failure =
                    DependencyFailure::caused_by("revocation.read", Dependency::Process, &error)
                        .or_kind(ErrorKind::Unavailable);
                log_failure!(WARN, failure, "the revocation state cannot be read");
                TokenRejection::Unavailable
            })?;
        RevocationRule::check(&identity, &status)?;
        Ok(identity)
    }

    /// The outcome of the review; concurrent calls with one token share one review.
    async fn memoized(&self, credential: &Credential) -> Result<TokenIdentity, TokenRejection> {
        let key = digest(credential);
        if let Some(known) = self.memo.get(&key).await
            && known.until <= self.ports.clock.now()
        {
            self.memo.invalidate(&key).await;
        }
        let entry = self
            .memo
            .get_with(key, async { self.reviewed(credential).await })
            .await;
        if entry.until <= self.ports.clock.now() {
            self.memo.invalidate(&key).await;
        }
        entry.outcome
    }

    /// Reviews the token; an outcome of an unavailable cluster is served to nobody else.
    async fn reviewed(&self, credential: &Credential) -> Reviewed {
        let now = self.ports.clock.now();
        let after = |ttl| now.checked_add(ttl).unwrap_or(now);
        let outcome = self.verify(credential, now).await;
        let until = match &outcome {
            Ok(identity) => after(REVIEW_MEMO_TTL).min(identity.expires_at()),
            Err(TokenRejection::Unavailable) => now,
            Err(_) => after(REFUSAL_MEMO_TTL),
        };
        Reviewed { outcome, until }
    }

    async fn verify(
        &self,
        credential: &Credential,
        now: SystemTime,
    ) -> Result<TokenIdentity, TokenRejection> {
        let claims = insecure_decode::<AccountClaims>(credential.expose())
            .map_err(|_error| TokenRejection::Invalid)?
            .claims;
        let principal = self.claimed_principal(&claims)?.clone();
        if instant(claims.exp)? <= now {
            return Err(TokenRejection::Expired);
        }
        let account = self
            .ports
            .review
            .review(credential, self.trust.audience())
            .await?;
        let confirmed = account.pod_bound
            && account.username == claims.sub
            && account
                .audiences
                .iter()
                .any(|audience| audience == self.trust.audience());
        if !confirmed {
            return Err(TokenRejection::Invalid);
        }
        identity_of(&claims, principal, &self.caller_audience)
    }

    /// The principal of the account that the token claims, when it is on the allow-list and the
    /// token claims the audience.
    fn claimed_principal(&self, claims: &AccountClaims) -> Result<&ServiceName, TokenRejection> {
        self.trust
            .principal_of(&claims.sub)
            .filter(|_principal| {
                claims
                    .aud
                    .iter()
                    .any(|audience| audience == self.trust.audience())
            })
            .ok_or(TokenRejection::Invalid)
    }
}

/// The identity of the service principal that an accepted token proves.
fn identity_of(
    claims: &AccountClaims,
    principal: ServiceName,
    caller_audience: &str,
) -> Result<TokenIdentity, TokenRejection> {
    let token = AccessToken::new(AccessTokenParts {
        subject: SubjectId::Service(principal),
        session: None,
        token_id: TokenId::new(&claims.jti)?,
        roles: vec![ROLE_SERVICE.to_owned()],
        issued_at: instant(claims.iat)?,
        expires_at: instant(claims.exp)?,
    })
    .with_audiences(vec![caller_audience.to_owned()]);
    Ok(TokenIdentity::from(&token))
}

fn instant(seconds: u64) -> Result<SystemTime, TokenRejection> {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or(TokenRejection::Invalid)
}

#[async_trait::async_trait]
impl TokenRepository for ServiceAccountTokenRepository {
    async fn resolve(&self, credential: &Credential) -> Result<TokenIdentity, TokenRejection> {
        if self.is_foreign(credential) {
            self.resolve_account(credential).await
        } else {
            self.ports.offline.resolve(credential).await
        }
    }
}

#[cfg(test)]
mod tests;
