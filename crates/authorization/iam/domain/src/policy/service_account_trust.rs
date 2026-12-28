//! Which Kubernetes `ServiceAccount` tokens IAM accepts from the callers of its own API, and as
//! which service principal (Story 16.7, ADR 0036).

use std::collections::BTreeMap;

use crate::value_object::service_name::ServiceName;

/// The prefix of the user name that Kubernetes gives a `ServiceAccount`.
const USERNAME_PREFIX: &str = "system:serviceaccount:";

/// The longest namespace: a DNS label.
const MAX_NAMESPACE: usize = 63;

/// The longest `ServiceAccount` name: a DNS subdomain.
const MAX_ACCOUNT: usize = 253;

/// Why an allow-list entry or a declared principal is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidServiceAccount {
    /// The entry is no `<name>=<account>` pair.
    #[error("{0:?} is not of the form <name>=system:serviceaccount:<namespace>:<name>")]
    Shape(String),
    /// The principal is no service name.
    #[error("{0:?} is not a service name")]
    Principal(String),
    /// The principal is a name that IAM reserves for itself.
    #[error("the service name {0} is reserved")]
    Reserved(ServiceName),
    /// The account is no `system:serviceaccount:<namespace>:<name>`.
    #[error("{0:?} is not of the form system:serviceaccount:<namespace>:<name>")]
    Account(String),
    /// The principal or the account is named by two entries.
    #[error("{0:?} is named twice")]
    Repeated(String),
}

/// One allow-list entry: a service principal and the `ServiceAccount` that may act as it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAccountBinding {
    principal: ServiceName,
    username: String,
}

impl ServiceAccountBinding {
    /// Parses `<name>=system:serviceaccount:<namespace>:<name>`.
    ///
    /// # Errors
    ///
    /// [`InvalidServiceAccount`] when the text has another form, the principal is no service name
    /// or a reserved one (`iam` and `federation`), or the account has no such user name.
    pub fn parse(text: &str) -> Result<Self, InvalidServiceAccount> {
        let (principal, username) = text
            .split_once('=')
            .ok_or_else(|| InvalidServiceAccount::Shape(text.to_owned()))?;
        let principal = ServiceName::new(principal)
            .map_err(|_error| InvalidServiceAccount::Principal(principal.to_owned()))?;
        if principal.is_iam() || principal.is_federation() {
            return Err(InvalidServiceAccount::Reserved(principal));
        }
        if !is_account_username(username) {
            return Err(InvalidServiceAccount::Account(username.to_owned()));
        }
        Ok(Self {
            principal,
            username: username.to_owned(),
        })
    }

    /// The service principal the account acts as.
    #[must_use]
    pub const fn principal(&self) -> &ServiceName {
        &self.principal
    }

    /// The user name of the account.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }
}

/// The audience a `ServiceAccount` token must be issued for and the accounts that are accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceAccountTrust {
    audience: String,
    principals: BTreeMap<String, ServiceName>,
}

impl ServiceAccountTrust {
    /// The trust in `bindings` for tokens of `audience`.
    ///
    /// # Errors
    ///
    /// [`InvalidServiceAccount::Repeated`] when two entries name one account or one principal, so
    /// that an audit record always names one account.
    pub fn new(
        audience: String,
        bindings: Vec<ServiceAccountBinding>,
    ) -> Result<Self, InvalidServiceAccount> {
        let mut principals = BTreeMap::new();
        for ServiceAccountBinding {
            principal,
            username,
        } in bindings
        {
            if principals.values().any(|known| *known == principal) {
                return Err(InvalidServiceAccount::Repeated(principal.to_string()));
            }
            if principals.insert(username.clone(), principal).is_some() {
                return Err(InvalidServiceAccount::Repeated(username));
            }
        }
        Ok(Self {
            audience,
            principals,
        })
    }

    /// The audience a token must be issued for.
    #[must_use]
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// The principal the account with `username` acts as; `None` for an account that is not on the
    /// allow-list.
    #[must_use]
    pub fn principal_of(&self, username: &str) -> Option<&ServiceName> {
        self.principals.get(username)
    }

    /// Each accepted principal with the namespace of its account.
    pub fn accounts(&self) -> impl Iterator<Item = (&ServiceName, &str)> {
        self.principals
            .iter()
            .filter_map(|(username, principal)| Some((principal, namespace_of(username)?)))
    }
}

/// The namespace of the account with `username`.
fn namespace_of(username: &str) -> Option<&str> {
    let (namespace, _name) = username.strip_prefix(USERNAME_PREFIX)?.split_once(':')?;
    Some(namespace)
}

/// Whether `username` is `system:serviceaccount:<namespace>:<name>`.
fn is_account_username(username: &str) -> bool {
    username
        .strip_prefix(USERNAME_PREFIX)
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(namespace, name)| {
            namespace.len() <= MAX_NAMESPACE
                && is_dns_label(namespace)
                && name.len() <= MAX_ACCOUNT
                && name.split('.').all(is_dns_label)
        })
}

/// Whether `text` is made of lower-case letters, digits and inner dashes.
fn is_dns_label(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests;
