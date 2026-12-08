//! `GATEWAY_ROUTER_URL`: where the gateway forwards the requests of federated routes, the
//! federation router sidecar of its own pod (ADR 0034, Story 5.4 of issue #27).
//!
//! The router listens on loopback only, so the setting names a loopback address: an IPv4 address
//! of `127.0.0.0/8`, `[::1]`, or `localhost` when every address it resolves to is a loopback one.
//! The name is resolved once, at start, and the first address is kept, so that a later change of
//! the resolver can never send a request off the pod. Any other host is a configuration error and
//! the gateway does not start.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs as _};

use axum::http::Uri;
use axum::http::uri::Authority;

use super::Parsed;

/// The reason of a value that is no `http://` URL with a host and a port and nothing else.
const NOT_A_ROUTER_URL: &str =
    "must be an http:// URL with a host and a port and no path, query or user information";

/// The reason of a host that is not a loopback address.
const NOT_LOOPBACK: &str =
    "must name a loopback address: 127.0.0.0/8, [::1] or localhost resolving to loopback only";

/// The one host name that may stand for a loopback address.
const LOCALHOST: &str = "localhost";

/// `GATEWAY_ROUTER_URL`: the loopback address of the router; `None` when empty or unset.
pub(super) fn router_url(raw: Option<&str>) -> Parsed<Option<SocketAddr>> {
    router_url_with(raw, resolve)
}

/// The same, with the resolver of `localhost` given.
fn router_url_with(
    raw: Option<&str>,
    resolver: fn(&str, u16) -> Vec<SocketAddr>,
) -> Parsed<Option<SocketAddr>> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let (host, port) = host_and_port(raw).ok_or_else(|| NOT_A_ROUTER_URL.to_owned())?;
    loopback(&host, port, resolver)
        .map(Some)
        .ok_or_else(|| NOT_LOOPBACK.to_owned())
}

/// The host and the port of an `http://` URL that has both and no path, query or user
/// information.
fn host_and_port(raw: &str) -> Option<(String, u16)> {
    let uri: Uri = raw.parse().ok()?;
    let bare = matches!(uri.path(), "" | "/") && uri.query().is_none();
    let authority = uri
        .authority()
        .filter(|_| uri.scheme_str() == Some("http") && bare)?;
    endpoint_of(authority)
}

/// The host, without the brackets of an IPv6 address, and the port of `authority`; `None` when it
/// carries user information or no port other than 0.
fn endpoint_of(authority: &Authority) -> Option<(String, u16)> {
    if authority.as_str().contains('@') {
        return None;
    }
    let port = authority.port_u16().filter(|port| *port != 0)?;
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    Some((host.to_ascii_lowercase(), port))
}

/// The address of `host` and `port` when it is a loopback one: an IP address as written, or the
/// first address of `localhost` when each of them is a loopback address.
fn loopback(
    host: &str,
    port: u16,
    resolver: fn(&str, u16) -> Vec<SocketAddr>,
) -> Option<SocketAddr> {
    if let Ok(address) = host.parse::<IpAddr>() {
        return address
            .is_loopback()
            .then_some(SocketAddr::new(address, port));
    }
    if host != LOCALHOST {
        return None;
    }
    let addresses = resolver(host, port);
    let first = addresses.first().copied()?;
    addresses
        .iter()
        .all(|address| address.ip().is_loopback())
        .then_some(first)
}

/// The addresses that the system resolver gives `host`; none when it cannot resolve it.
fn resolve(host: &str, port: u16) -> Vec<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
