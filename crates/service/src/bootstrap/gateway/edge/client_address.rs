//! The client address behind the edge proxy (Story 16.5, ADR 0035): which peers may name the
//! client of a request, and what the header they name it in holds.
//!
//! Nothing is read unless `GATEWAY_CLIENT_ADDRESS_HEADER` is set. The header is always removed, so
//! an upstream never receives it, and it counts only from a peer inside
//! `GATEWAY_PROXY_TRUSTED_CIDRS` and only as one plain IP address. Any other value is counted in
//! `proxy_header_refused_total` and the address of the peer is used.

use std::net::{IpAddr, SocketAddr};

use axum::http::{HeaderMap, HeaderName};
use iam_domain::ClientNetwork;

use crate::config::ClientAddressSettings;

/// The metric of the client addresses that a peer named and the gateway did not take.
pub const REFUSED_METRIC: &str = "proxy_header_refused_total";

/// Counts a header, or a Proxy Protocol header, that `peer` sent and the gateway refused.
pub fn count_refused(peer: IpAddr, reason: &'static str) {
    let metric = REFUSED_METRIC;
    let peer_network = ClientNetwork::from(peer);
    tracing::debug!(metric, %peer_network, reason, "a client address named by a peer was refused");
}

/// The rule of one connection: the address of its peer and what the peer may say.
#[derive(Debug, Clone)]
pub struct PeerRule {
    peer: IpAddr,
    trusted: bool,
    header: Option<HeaderName>,
}

impl PeerRule {
    /// The rule of the connection of `peer` under `settings`.
    #[must_use]
    pub fn new(settings: &ClientAddressSettings, peer: SocketAddr) -> Self {
        Self {
            peer: peer.ip(),
            trusted: settings.trusted.contains(peer.ip()),
            header: settings.header.clone(),
        }
    }

    /// Whether the address of the client may come from a header, whoever the peer is.
    #[must_use]
    pub const fn reads_header(&self) -> bool {
        self.header.is_some()
    }

    /// Whether the connection is one of the pool of the edge, which carries the requests of many
    /// clients.
    #[must_use]
    pub const fn is_pooled(&self) -> bool {
        self.trusted && self.header.is_some()
    }

    /// Removes the client-address header from `headers`, under every spelling that folds to it, and
    /// returns the address of the client of the request.
    pub fn take(&self, headers: &mut HeaderMap) -> IpAddr {
        let Some(name) = &self.header else {
            return self.peer;
        };
        let named = self.named(headers, name);
        strip(headers, name);
        match named {
            Named::Client(client) => client,
            Named::Nobody => self.peer,
            Named::Refused(reason) => {
                count_refused(self.peer, reason);
                self.peer
            }
        }
    }

    fn named(&self, headers: &HeaderMap, name: &HeaderName) -> Named {
        let mut values = headers.get_all(name).iter();
        let Some(value) = values.next() else {
            return Named::Nobody;
        };
        if !self.trusted {
            return Named::Refused("untrusted_peer");
        }
        if values.next().is_some() {
            return Named::Refused("repeated_header");
        }
        value
            .to_str()
            .ok()
            .and_then(|text| text.parse::<IpAddr>().ok())
            .map_or(Named::Refused("not_one_address"), Named::Client)
    }
}

/// What the header of a request says about its client.
enum Named {
    /// The request has no such header.
    Nobody,
    /// The header names this client.
    Client(IpAddr),
    /// The header is there and does not count.
    Refused(&'static str),
}

/// Removes every header whose name is `name` once `_` is read as `-`, as CGI-style frameworks do.
fn strip(headers: &mut HeaderMap, name: &HeaderName) {
    let folded = name.as_str().replace('_', "-");
    let spellings: Vec<HeaderName> = headers
        .keys()
        .filter(|candidate| candidate.as_str().replace('_', "-") == folded)
        .cloned()
        .collect();
    for spelling in spellings {
        headers.remove(spelling);
    }
}

#[cfg(test)]
mod tests;
