//! The network of a client, which is all that a log may hold of its address.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// The network of a client address: the first three bytes of an IPv4 address (`/24`) or the first
/// three groups of an IPv6 address (`/48`).
///
/// There is no way back to the address, so a record that holds a network cannot leak one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientNetwork(IpAddr);

impl ClientNetwork {
    /// The first address of the network, for a reader that takes nothing but an address.
    #[must_use]
    pub const fn first_address(self) -> IpAddr {
        self.0
    }
}

impl From<IpAddr> for ClientNetwork {
    /// The network of `address`. An IPv4 address in IPv6 form gives the network of the IPv4
    /// address.
    fn from(address: IpAddr) -> Self {
        Self(match address.to_canonical() {
            IpAddr::V4(address) => {
                let [first, second, third, _host] = address.octets();
                IpAddr::V4(Ipv4Addr::new(first, second, third, 0))
            }
            IpAddr::V6(address) => {
                let [first, second, third, ..] = address.segments();
                IpAddr::V6(Ipv6Addr::new(first, second, third, 0, 0, 0, 0, 0))
            }
        })
    }
}

impl fmt::Display for ClientNetwork {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = if self.0.is_ipv4() { 24 } else { 48 };
        write!(formatter, "{}/{prefix}", self.0)
    }
}

/// The text is no network of a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("this is not a client network")]
pub struct InvalidClientNetwork;

impl FromStr for ClientNetwork {
    type Err = InvalidClientNetwork;

    /// Reads what `Display` writes.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (address, _prefix) = text.split_once('/').ok_or(InvalidClientNetwork)?;
        let address: IpAddr = address.parse().map_err(|_error| InvalidClientNetwork)?;
        let network = Self::from(address);
        (network.to_string() == text)
            .then_some(network)
            .ok_or(InvalidClientNetwork)
    }
}

#[cfg(test)]
mod tests;
