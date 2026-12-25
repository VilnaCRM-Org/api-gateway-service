//! The closed set of system roles that `service iam-bootstrap --principal` gives a service
//! principal (Story 16.7, ADR 0036).

use crate::value_object::reserved_permission::{ReservedPermission, ServiceScope};
use crate::value_object::service_name::ServiceName;

/// What the route Job of a service calls: it reads and applies the route set of its hosts, keeps
/// the upstream those routes name and looks up the rate policies they name.
const ROUTE_REGISTRAR: [&str; 7] = [
    "rest:iam:GET /api/route-configurations/{}",
    "rest:iam:PUT /api/route-configurations/{}",
    "rest:iam:GET /api/upstreams",
    "rest:iam:GET /api/upstreams/{}",
    "rest:iam:POST /api/upstreams",
    "rest:iam:PATCH /api/upstreams/{}",
    "rest:iam:GET /api/rate-policies",
];

/// What the policy drill calls: it starts a resync, follows its bulk operation and reads the
/// policy status.
const POLICY_DRILL: [&str; 3] = [
    "iam:policy:resync",
    "rest:iam:GET /api/bulk-operations/{}",
    "rest:iam:GET /api/policy-status",
];

/// The principal cannot hold the role.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the service name {0} cannot be a route registrar")]
pub struct UnscopedPrincipal(pub ServiceName);

/// A role of an automated service principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationRole {
    /// Registers the routes and the upstream of the catalogue service of the principal's name.
    RouteRegistrar,
    /// Starts a policy resync and reads its progress and the policy status.
    PolicyDrill,
}

impl AutomationRole {
    /// Every role.
    pub const ALL: [Self; 2] = [Self::RouteRegistrar, Self::PolicyDrill];

    /// The name of the option value.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::RouteRegistrar => "route-registrar",
            Self::PolicyDrill => "policy-drill",
        }
    }

    /// The role with `name`; `None` for a name outside the closed set.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.name() == name)
    }

    /// The description of the system role.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::RouteRegistrar => "Registers the routes and the upstream of one service.",
            Self::PolicyDrill => "Starts a policy resync and reads the policy status.",
        }
    }

    /// The name of the system role that `principal` gets.
    ///
    /// The grants of a route registrar name one service, so each registrar has a role of its own.
    #[must_use]
    pub fn role_name(self, principal: &ServiceName) -> String {
        match self {
            Self::RouteRegistrar => format!("{}-{principal}", self.name()),
            Self::PolicyDrill => self.name().to_owned(),
        }
    }

    /// The grants of the system role that `principal` gets, as text.
    ///
    /// # Errors
    ///
    /// [`UnscopedPrincipal`] when the route key of the name is no key of one service: `iam:route:`
    /// followed by `anonymous` is the key that makes routes public, and nobody changes the routes
    /// of the services `iam` and `federation` through a route set.
    pub fn grants(self, principal: &ServiceName) -> Result<Vec<String>, UnscopedPrincipal> {
        let keys: &[&str] = match self {
            Self::RouteRegistrar => &ROUTE_REGISTRAR,
            Self::PolicyDrill => &POLICY_DRILL,
        };
        let mut grants: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
        if self == Self::RouteRegistrar {
            grants.push(route_key(principal)?);
        }
        Ok(grants)
    }
}

/// The text of `iam:route:{principal}`.
fn route_key(principal: &ServiceName) -> Result<String, UnscopedPrincipal> {
    let refused = || UnscopedPrincipal(principal.clone());
    if principal.is_iam() || principal.is_federation() {
        return Err(refused());
    }
    let key = ReservedPermission::Route(ServiceScope::Service(principal.clone()));
    let text = key.to_string();
    if ReservedPermission::parse(&text).ok() == Some(key) {
        Ok(text)
    } else {
        Err(refused())
    }
}

#[cfg(test)]
mod tests;
