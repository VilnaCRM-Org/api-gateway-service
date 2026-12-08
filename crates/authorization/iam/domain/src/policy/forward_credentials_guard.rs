//! `ForwardCredentialsGuard`: only a holder of `iam:upstream:credentials` creates an upstream that
//! forwards the caller's credentials or turns that setting on (FR-4, FR-56).

use std::time::SystemTime;

use crate::policy::subject_policy::SubjectPolicy;
use crate::upstream::settings::UpstreamSettings;
use crate::value_object::reserved_permission::ReservedPermission;

/// The refusal of a change that needs `iam:upstream:credentials`; the application answers 403.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Forwarding the credentials of the caller to an upstream needs iam:upstream:credentials.")]
pub struct ForwardCredentialsRefused;

impl ForwardCredentialsRefused {
    /// The machine-readable refusal code.
    pub const CODE: &'static str = "forward_credentials_forbidden";
}

/// Checks the principal of an upstream change against the `forwardCredentials` setting.
#[derive(Debug, Clone, Copy)]
pub struct ForwardCredentialsGuard;

impl ForwardCredentialsGuard {
    /// Whether creating an upstream needs the key: it forwards the credentials.
    #[must_use]
    pub const fn needs_key_on_create(settings: &UpstreamSettings) -> bool {
        settings.forward_credentials()
    }

    /// Whether an update needs the key: the updated upstream forwards the credentials and either
    /// the stored one did not (the update turns the setting on) or the update moves the
    /// destination (namespace, service name, port, protocol or catalogue service), which creates a
    /// new place that receives the tokens. Turning the setting off, and changing a tuning member
    /// (timeouts, limits) of an upstream that already forwards, need no key.
    #[must_use]
    pub fn needs_key_on_update(before: &UpstreamSettings, after: &UpstreamSettings) -> bool {
        after.forward_credentials()
            && (!before.forward_credentials() || Self::moves_destination(before, after))
    }

    /// Whether the update points the upstream at another destination: another namespace, Service
    /// name, port, protocol or catalogue service. Such an update is also refused while a subgraph
    /// registration is bound to the upstream (security audit of Stories 8.5 and 8.6 of issue #27).
    #[must_use]
    pub fn moves_destination(before: &UpstreamSettings, after: &UpstreamSettings) -> bool {
        before.namespace() != after.namespace()
            || before.service_name() != after.service_name()
            || before.port() != after.port()
            || before.protocol() != after.protocol()
            || before.catalog_service() != after.catalog_service()
    }

    /// Lets a change that needs the key through when the actor's policy holds
    /// `iam:upstream:credentials` at global scope at `now`.
    ///
    /// # Errors
    ///
    /// [`ForwardCredentialsRefused`] for an actor without the key.
    pub fn check_policy(
        policy: &SubjectPolicy,
        now: SystemTime,
    ) -> Result<(), ForwardCredentialsRefused> {
        if policy.holds_reserved(&ReservedPermission::UpstreamCredentials, now) {
            Ok(())
        } else {
            Err(ForwardCredentialsRefused)
        }
    }
}

#[cfg(test)]
mod tests;
