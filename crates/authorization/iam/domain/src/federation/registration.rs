//! The registration of a service as a Federation v2 subgraph: the routing URL the federation router
//! calls for it (ADR 0034).
//!
//! A service joins the supergraph when it holds a registration and an active Federation v2 SDL.
//! Routing URLs are deployment data of the registration and never come from the SDL.
//!
//! A registration may also bind the subgraph to a gateway upstream and the absolute path at which
//! that upstream serves it (Story 8.3), so that the gateway can call the subgraph directly.

use std::time::SystemTime;

use crate::error::{InvalidRoutingUrl, InvalidSubgraphPath};
use crate::federation::subgraph::SubgraphName;
use crate::value_object::identifier::UpstreamId;
use crate::value_object::service_name::ServiceName;

/// The URL the federation router calls for a subgraph: `http` or `https`, with a host, without user
/// information or a fragment, at most 2,048 bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoutingUrl(String);

impl RoutingUrl {
    /// The largest routing URL, in bytes.
    pub const MAX_BYTES: usize = 2_048;

    /// Validates a routing URL.
    ///
    /// # Errors
    ///
    /// [`InvalidRoutingUrl::Length`] above [`Self::MAX_BYTES`], [`InvalidRoutingUrl::Scheme`] for a
    /// scheme other than `http` or `https`, [`InvalidRoutingUrl::Fragment`] for a `#`,
    /// [`InvalidRoutingUrl::UserInfo`] for an `@` before the host and
    /// [`InvalidRoutingUrl::Format`] for a missing host, a port that is not a number from 1 to
    /// 65,535, a space or a control character.
    pub fn new(value: &str) -> Result<Self, InvalidRoutingUrl> {
        if value.len() > Self::MAX_BYTES {
            return Err(InvalidRoutingUrl::Length);
        }
        let rest = value
            .strip_prefix("https://")
            .or_else(|| value.strip_prefix("http://"))
            .ok_or(InvalidRoutingUrl::Scheme)?;
        if value.contains('#') {
            return Err(InvalidRoutingUrl::Fragment);
        }
        if value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(InvalidRoutingUrl::Format);
        }
        check_authority(authority(rest))?;
        Ok(Self(value.to_owned()))
    }

    /// The URL.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RoutingUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The authority of the URL after its scheme: everything up to the first `/` or `?`.
fn authority(rest: &str) -> &str {
    rest.split(['/', '?']).next().unwrap_or_default()
}

/// Checks the authority: no user information, a host, and at most a valid port.
fn check_authority(authority: &str) -> Result<(), InvalidRoutingUrl> {
    if authority.contains('@') {
        return Err(InvalidRoutingUrl::UserInfo);
    }
    let (host, port) = split_port(authority);
    if host.is_empty() || !port.is_none_or(is_port) {
        return Err(InvalidRoutingUrl::Format);
    }
    Ok(())
}

/// The host and the port of an authority; a bracketed IPv6 host keeps its colons.
fn split_port(authority: &str) -> (&str, Option<&str>) {
    let host_end = authority.rfind(']').unwrap_or_default();
    let colon = authority
        .get(host_end..)
        .and_then(|tail| tail.find(':'))
        .map(|offset| host_end.saturating_add(offset));
    colon.map_or((authority, None), |at| {
        (
            authority.get(..at).unwrap_or_default(),
            authority.get(at.saturating_add(1)..),
        )
    })
}

/// Whether the text is a port number from 1 to 65,535 written in digits only.
fn is_port(port: &str) -> bool {
    port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|port| port > 0)
}

/// The absolute path at which a bound gateway upstream serves a subgraph.
///
/// It starts with `/`, holds only the bytes that an HTTP request target accepts in its path (so
/// no query, fragment, space, control character or non-ASCII character, which must be
/// percent-encoded) and has at most 2,048 bytes. A stored path is therefore always a request
/// target the gateway can send.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubgraphPath(String);

impl SubgraphPath {
    /// The largest path, in bytes.
    pub const MAX_BYTES: usize = 2_048;

    /// The path of a binding that names none.
    pub const DEFAULT: &'static str = "/graphql";

    /// Validates a path.
    ///
    /// # Errors
    ///
    /// [`InvalidSubgraphPath::Length`] above [`Self::MAX_BYTES`],
    /// [`InvalidSubgraphPath::Relative`] for a path that does not start with `/` and
    /// [`InvalidSubgraphPath::Format`] for a byte that a request target does not accept in its
    /// path: `?`, `#`, a space, a control character, `<`, `>`, `` ` `` and every byte of a
    /// non-ASCII character.
    pub fn new(value: &str) -> Result<Self, InvalidSubgraphPath> {
        if value.len() > Self::MAX_BYTES {
            return Err(InvalidSubgraphPath::Length);
        }
        if !value.starts_with('/') {
            return Err(InvalidSubgraphPath::Relative);
        }
        if !value.bytes().all(is_path_byte) {
            return Err(InvalidSubgraphPath::Format);
        }
        Ok(Self(value.to_owned()))
    }

    /// The path of a binding that names none: [`Self::DEFAULT`].
    #[must_use]
    pub fn default_path() -> Self {
        Self(Self::DEFAULT.to_owned())
    }

    /// The path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SubgraphPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether `byte` may stand unencoded in the path of an HTTP request target: the bytes that the
/// `http` crate's request-target parser accepts there, without `?` and `#`, which end the path.
const fn is_path_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'"' | b'$'..=b';' | b'=' | b'@'..=b'_' | b'a'..=b'z' | b'{' | b'|' | b'}' | b'~'
    )
}

/// The gateway upstream that serves a subgraph and the path at which it serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphBinding {
    /// The upstream that serves the subgraph.
    pub upstream_id: UpstreamId,
    /// The absolute path at which the upstream serves the subgraph.
    pub path: SubgraphPath,
}

impl SubgraphBinding {
    /// The binding that an optional upstream and an optional path name: none without either, the
    /// upstream at `path` or at [`SubgraphPath::DEFAULT`] otherwise.
    ///
    /// # Errors
    ///
    /// The [`InvalidSubgraphPath`] of [`SubgraphPath::new`], and [`InvalidSubgraphPath::Unbound`]
    /// for a path without an upstream; its property path is
    /// [`InvalidSubgraphPath::PROPERTY_PATH`], `path`.
    pub fn from_request(
        upstream_id: Option<UpstreamId>,
        path: Option<&str>,
    ) -> Result<Option<Self>, InvalidSubgraphPath> {
        let path = path.map(SubgraphPath::new).transpose()?;
        match (upstream_id, path) {
            (None, None) => Ok(None),
            (None, Some(_path)) => Err(InvalidSubgraphPath::Unbound),
            (Some(upstream_id), path) => Ok(Some(Self {
                upstream_id,
                path: path.unwrap_or_else(SubgraphPath::default_path),
            })),
        }
    }
}

/// The stored state of a registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphRegistrationParts {
    /// The registered service; one registration per service.
    pub service: ServiceName,
    /// The URL the federation router calls for the subgraph.
    pub routing_url: RoutingUrl,
    /// The gateway upstream that serves the subgraph, if it is bound to one.
    pub binding: Option<SubgraphBinding>,
    /// When the service was first registered.
    pub created_at: SystemTime,
    /// When the routing URL or the binding was last written.
    pub updated_at: SystemTime,
}

/// The registration of a service as a subgraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubgraphRegistration {
    parts: SubgraphRegistrationParts,
}

impl SubgraphRegistration {
    /// Registers `service` with its routing URL and without a binding at `at` (from the `Clock`
    /// port).
    ///
    /// # Errors
    ///
    /// The [`InvalidRoutingUrl`] of [`RoutingUrl::new`]; its property path is
    /// [`InvalidRoutingUrl::PROPERTY_PATH`], `routingUrl`.
    pub fn register(
        service: ServiceName,
        routing_url: &str,
        at: SystemTime,
    ) -> Result<Self, InvalidRoutingUrl> {
        Ok(Self::restore(SubgraphRegistrationParts {
            service,
            routing_url: RoutingUrl::new(routing_url)?,
            binding: None,
            created_at: at,
            updated_at: at,
        }))
    }

    /// Rebuilds a stored registration.
    #[must_use]
    pub const fn restore(parts: SubgraphRegistrationParts) -> Self {
        Self { parts }
    }

    /// The same registration with `routing_url`, written at `at`; the time of the first
    /// registration stays.
    #[must_use]
    pub fn with_routing_url(mut self, routing_url: RoutingUrl, at: SystemTime) -> Self {
        self.parts.routing_url = routing_url;
        self.parts.updated_at = at;
        self
    }

    /// The same registration with `binding`, written at `at`; the time of the first registration
    /// stays.
    #[must_use]
    pub fn with_binding(mut self, binding: Option<SubgraphBinding>, at: SystemTime) -> Self {
        self.parts.binding = binding;
        self.parts.updated_at = at;
        self
    }

    /// The state of the registration.
    #[must_use]
    pub const fn parts(&self) -> &SubgraphRegistrationParts {
        &self.parts
    }

    /// The subgraph the registration names.
    #[must_use]
    pub fn subgraph(&self) -> SubgraphName {
        SubgraphName::new(self.parts.service.clone())
    }
}

#[cfg(test)]
mod tests;
