//! `GATEWAY_CLIENT_ADDRESS_HEADER` and `GATEWAY_PROXY_TRUSTED_CIDRS`: who may tell the gateway the
//! address of a client, and in which header (Story 16.5, ADR 0035).

use std::net::IpAddr;

use axum::http::HeaderName;
use axum::http::header;

use super::{AppEnv, Collector, ConfigProblem, GatewayArgs, Parsed};

const HEADER: &str = "GATEWAY_CLIENT_ADDRESS_HEADER";
const TRUSTED: &str = "GATEWAY_PROXY_TRUSTED_CIDRS";

/// Headers that mean something else, so that the gateway cannot take an address from them and
/// remove them.
const RESERVED: [HeaderName; 9] = [
    header::AUTHORIZATION,
    header::CONNECTION,
    header::CONTENT_LENGTH,
    header::CONTENT_TYPE,
    header::COOKIE,
    header::HOST,
    header::ORIGIN,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Where the gateway takes the address of a client from; the default is the connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientAddressSettings {
    /// The header in which a trusted peer names the client; `None` reads no header.
    pub header: Option<HeaderName>,
    /// The peers whose header, or Proxy Protocol header, counts.
    pub trusted: TrustedPeers,
}

/// The networks of `GATEWAY_PROXY_TRUSTED_CIDRS`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedPeers(Vec<Network>);

impl TrustedPeers {
    /// Whether no network is trusted.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `peer` lies inside one of the networks; an IPv4-mapped address counts as its IPv4
    /// form.
    #[must_use]
    pub fn contains(&self, peer: IpAddr) -> bool {
        let peer = peer.to_canonical();
        self.0.iter().any(|network| network.contains(peer))
    }

    /// The networks of a comma-separated list such as `10.42.0.0/16,fd00::/8`.
    ///
    /// # Errors
    ///
    /// Why an entry is no network.
    pub fn parse(list: &str) -> Result<Self, String> {
        list.split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(Network::parse)
            .collect::<Option<Vec<_>>>()
            .map(Self)
            .ok_or_else(|| {
                "must be a comma-separated list of networks such as 10.42.0.0/16, each with the \
                 first address of the network and a prefix length above 0"
                    .to_owned()
            })
    }
}

/// An address range: its first address and the length of its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Network {
    first: IpAddr,
    prefix: u32,
}

impl Network {
    fn parse(entry: &str) -> Option<Self> {
        let (first, prefix) = entry.split_once('/')?;
        let first: IpAddr = first.parse().ok()?;
        let prefix: u32 = prefix.parse().ok()?;
        let (bits, width) = bits_of(first);
        let host = width.checked_sub(prefix)?;
        let starts_the_network = prefix > 0 && bits.trailing_zeros() >= host;
        starts_the_network.then_some(Self { first, prefix })
    }

    fn contains(self, address: IpAddr) -> bool {
        let ((first, width), (bits, other)) = (bits_of(self.first), bits_of(address));
        let host = width.saturating_sub(self.prefix);
        width == other && (first ^ bits).checked_shr(host).unwrap_or(0) == 0
    }
}

/// The bits of an address and how many there are.
fn bits_of(address: IpAddr) -> (u128, u32) {
    match address {
        IpAddr::V4(v4) => (u128::from(v4.to_bits()), 32),
        IpAddr::V6(v6) => (v6.to_bits(), 128),
    }
}

/// The two variables, checked against each other and against `GATEWAY_PROXY_PROTOCOL`.
///
/// The header needs a trusted network, and so does the Proxy Protocol with `APP_ENV=prod`; the two
/// ways to name a client exclude each other.
pub(super) fn client_address(
    collector: &mut Collector,
    args: &GatewayArgs,
    app_env: Option<AppEnv>,
    proxy_protocol: Option<bool>,
) -> Option<ClientAddressSettings> {
    let header = collector.collect(
        HEADER,
        header_name(args.gateway_client_address_header.as_deref()),
    );
    let trusted = collector.collect(
        TRUSTED,
        TrustedPeers::parse(args.gateway_proxy_trusted_cidrs.as_deref().unwrap_or("")),
    );
    let settings = ClientAddressSettings {
        header: header?,
        trusted: trusted?,
    };
    let by_protocol = proxy_protocol == Some(true);
    if settings.header.is_some() && by_protocol {
        collector.problems.push(ConfigProblem {
            variable: HEADER,
            reason: "cannot be set when GATEWAY_PROXY_PROTOCOL is true".to_owned(),
        });
        return None;
    }
    let needed = settings.header.is_some() || (by_protocol && app_env == Some(AppEnv::Prod));
    if needed && settings.trusted.is_empty() {
        collector.problems.push(ConfigProblem {
            variable: TRUSTED,
            reason: "is required to read the address of a client from a peer".to_owned(),
        });
        return None;
    }
    Some(settings)
}

/// The header name, `None` when the variable is empty or unset.
fn header_name(raw: Option<&str>) -> Parsed<Option<HeaderName>> {
    let Some(raw) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    HeaderName::from_bytes(raw.as_bytes())
        .ok()
        .filter(|name| !RESERVED.contains(name))
        .map(Some)
        .ok_or_else(|| "must be the name of a header that has no other meaning".to_owned())
}

#[cfg(test)]
mod tests;
