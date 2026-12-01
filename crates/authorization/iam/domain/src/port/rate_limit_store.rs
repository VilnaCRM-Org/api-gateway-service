//! Port of the shared rate counters (FR-65).

use shared_domain::BoxError;

use crate::rate_limit::decision::RateDecision;
use crate::rate_limit::key::RateKey;
use crate::rate_limit::rule::RateDecisionRule;
use crate::value_object::identifier::RatePolicyId;

/// The shared counter could not be asked.
#[derive(Debug, thiserror::Error)]
pub enum RateLimitStoreError {
    /// The store cannot be reached, timed out or answered with a failure.
    #[error("the rate limit store is unavailable")]
    Unavailable(#[source] BoxError),
}

/// One policy of a stage to decide a request against: the policy, the key it counts and the rule
/// it is decided with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateCheck<'check> {
    /// The policy.
    pub policy_id: &'check RatePolicyId,
    /// The key the policy counts for the request.
    pub key: &'check RateKey,
    /// The rule of the policy.
    pub rule: &'check RateDecisionRule,
}

/// Decides requests against the counters that every gateway pod shares, so a quota holds across
/// the whole fleet.
///
/// The caller bounds every call with `RATE_LIMIT_STORE_TIMEOUT`; a failure makes it fall back to
/// the [`LocalRateLimiter`](crate::LocalRateLimiter).
#[async_trait::async_trait]
pub trait RateLimitStore: std::fmt::Debug + Send + Sync {
    /// Decides one request of `key` under `policy_id` with `rule` and records an admitted request
    /// in the counter of the key.
    ///
    /// # Errors
    ///
    /// [`RateLimitStoreError::Unavailable`] when the store cannot decide; the counter is then
    /// unchanged as far as the caller knows.
    async fn check(
        &self,
        policy_id: &RatePolicyId,
        key: &RateKey,
        rule: &RateDecisionRule,
    ) -> Result<RateDecision, RateLimitStoreError>;

    /// Decides one request against every check in order, the way [`RateLimitStore::check`]
    /// decides each: the first check that rejects ends the decision with its answer, and the
    /// checks before it recorded the request. A store that can do it answers in one round trip
    /// (Story 2.4 of #23, FR-11); this default asks [`RateLimitStore::check`] once per check.
    ///
    /// # Errors
    ///
    /// [`RateLimitStoreError::Unavailable`] when the store cannot decide.
    async fn check_all(
        &self,
        checks: &[RateCheck<'_>],
    ) -> Result<RateDecision, RateLimitStoreError> {
        for check in checks {
            let decision = self.check(check.policy_id, check.key, check.rule).await?;
            if !decision.is_admitted() {
                return Ok(decision);
            }
        }
        Ok(RateDecision::Admit)
    }
}

#[cfg(test)]
mod tests;
