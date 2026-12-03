//! The CORS policy of a route.

use crate::error::InvalidRoute;
use crate::value_object::http_method::HttpMethod;

/// The largest `maxAgeSeconds` of a CORS policy: one day.
const MAX_AGE_SECONDS: i64 = 86_400;

/// The unvalidated values of a CORS policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsDraft {
    /// The allowed origins, each exact.
    pub origins: Vec<String>,
    /// The allowed methods.
    pub methods: Vec<HttpMethod>,
    /// The allowed request headers.
    pub headers: Vec<String>,
    /// Whether credentials are allowed.
    pub allow_credentials: bool,
    /// How long a preflight answer may be cached, in seconds.
    pub max_age_seconds: i64,
}

/// A CORS policy: exact `https` origins (no wildcard), methods, headers, `allowCredentials` and a
/// `maxAgeSeconds` of at most 86,400.
///
/// A policy rebuilt from storage with [`CorsPolicy::restored`], or kept unchanged by a write through
/// [`CorsPolicy::revised`], may still hold the exact `http` origins written before `https` was
/// required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsPolicy {
    origins: Vec<String>,
    methods: Vec<HttpMethod>,
    headers: Vec<String>,
    allow_credentials: bool,
    max_age_seconds: u32,
}

impl CorsPolicy {
    /// Validates the draft.
    ///
    /// # Errors
    ///
    /// Every violation, in the order origins, headers, max age: [`InvalidRoute::CorsOriginRequired`],
    /// [`InvalidRoute::CorsOriginFormat`], [`InvalidRoute::CorsHeaderFormat`] and
    /// [`InvalidRoute::CorsMaxAgeRange`].
    pub fn new(draft: CorsDraft) -> Result<Self, Vec<InvalidRoute>> {
        Self::checked(draft, OriginRule::HttpsOnly)
    }

    /// Rebuilds a policy that was valid when it was written: a stored route row or a logged
    /// policy-state record may still carry the exact `http://` origins accepted before FR-57 and
    /// FR-89 required `https`, so this accepts an exact `http` or `https` origin and keeps every
    /// other rule of [`CorsPolicy::new`]. Persistence adapters call it, and
    /// [`CorsPolicy::revised`] calls it to recognise a policy that a write keeps unchanged.
    ///
    /// # Errors
    ///
    /// The violations of [`CorsPolicy::new`], with a plain `http://` origin accepted.
    pub fn restored(draft: CorsDraft) -> Result<Self, Vec<InvalidRoute>> {
        Self::checked(draft, OriginRule::HttpOrHttps)
    }

    /// Validates the draft of a write that may keep the policy a route already has: a draft that
    /// rebuilds exactly the `kept` policy keeps it, plain `http://` origins included, because the
    /// write changes nothing about it; a new or changed policy follows [`CorsPolicy::new`], so
    /// every origin it adds or changes is `https` (FR-57, FR-89).
    ///
    /// # Errors
    ///
    /// The violations of [`CorsPolicy::new`] when the draft is not the `kept` policy.
    pub fn revised(draft: CorsDraft, kept: Option<&Self>) -> Result<Self, Vec<InvalidRoute>> {
        match Self::restored(draft.clone()) {
            Ok(policy) if kept == Some(&policy) => Ok(policy),
            _ => Self::new(draft),
        }
    }

    /// Validates the draft with the origin rule.
    fn checked(draft: CorsDraft, rule: OriginRule) -> Result<Self, Vec<InvalidRoute>> {
        let violations = Self::violations(&draft, rule);
        match u32::try_from(draft.max_age_seconds) {
            Ok(max_age_seconds) if violations.is_empty() => Ok(Self {
                origins: draft.origins,
                methods: draft.methods,
                headers: draft.headers,
                allow_credentials: draft.allow_credentials,
                max_age_seconds,
            }),
            _ => Err(violations),
        }
    }

    /// The violations of the draft, in the order origins, headers, max age.
    fn violations(draft: &CorsDraft, rule: OriginRule) -> Vec<InvalidRoute> {
        let origins = if draft.origins.is_empty() {
            Some(InvalidRoute::CorsOriginRequired)
        } else {
            (!draft.origins.iter().all(|origin| rule.admits(origin)))
                .then_some(InvalidRoute::CorsOriginFormat)
        };
        let headers = (!draft.headers.iter().all(|header| is_token(header)))
            .then_some(InvalidRoute::CorsHeaderFormat);
        let max_age = (!(0..=MAX_AGE_SECONDS).contains(&draft.max_age_seconds))
            .then_some(InvalidRoute::CorsMaxAgeRange);
        [origins, headers, max_age].into_iter().flatten().collect()
    }

    /// The allowed origins.
    #[must_use]
    pub fn origins(&self) -> &[String] {
        &self.origins
    }

    /// The allowed methods.
    #[must_use]
    pub fn methods(&self) -> &[HttpMethod] {
        &self.methods
    }

    /// The allowed request headers.
    #[must_use]
    pub fn headers(&self) -> &[String] {
        &self.headers
    }

    /// Whether credentials are allowed.
    #[must_use]
    pub const fn allow_credentials(&self) -> bool {
        self.allow_credentials
    }

    /// How long a preflight answer may be cached, in seconds.
    #[must_use]
    pub const fn max_age_seconds(&self) -> u32 {
        self.max_age_seconds
    }
}

/// Which schemes an exact origin may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OriginRule {
    /// Only `https://`: the rule of every write (FR-57, FR-89).
    HttpsOnly,
    /// `http://` or `https://`: the rule of data written before FR-57 and FR-89.
    HttpOrHttps,
}

impl OriginRule {
    /// Whether the value is an exact origin under this rule.
    fn admits(self, value: &str) -> bool {
        let authority = match self {
            Self::HttpsOnly => value.strip_prefix("https://"),
            Self::HttpOrHttps => value
                .strip_prefix("https://")
                .or_else(|| value.strip_prefix("http://")),
        };
        authority.is_some_and(is_exact_authority)
    }
}

/// A non-empty authority of visible characters without a path, a query, a wildcard or a space.
fn is_exact_authority(authority: &str) -> bool {
    !authority.is_empty()
        && authority.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':' | b'[' | b']')
        })
}

/// An HTTP token: visible ASCII without separators.
fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

#[cfg(test)]
mod tests;
