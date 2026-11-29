//! Where the Valkey store connects: one server, or the master that Sentinel names.

use std::time::Duration;

use redis::aio::MultiplexedConnection;
use redis::sentinel::{SentinelClient, SentinelNodeConnectionInfo, SentinelServerType};
use redis::{AsyncConnectionConfig, IntoConnectionInfo as _};

/// The port Sentinel listens on when a node of `redis+sentinel://` names none.
const DEFAULT_SENTINEL_PORT: u16 = 26379;

/// The longest the store waits to open a connection, a Sentinel lookup included.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(1);

/// The longest the store waits for the reply to one command, so a connection that hangs fails by
/// itself even when nobody drops the call; the application bounds each call far below it.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The URL does not name a Valkey server or a Sentinel group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidValkeyUrl {
    /// The scheme is neither `redis` nor `redis+sentinel`.
    #[error("the scheme must be redis:// or redis+sentinel://")]
    Scheme,
    /// A `redis://` URL that the client cannot read.
    #[error("the URL does not name a server")]
    Server,
    /// A `redis+sentinel://` URL without a node list, with a node that has no host or a bad port.
    #[error("the Sentinel URL needs host[:port] nodes separated by commas")]
    SentinelNodes,
    /// A `redis+sentinel://` URL without the name of the monitored service, or with more.
    #[error("the Sentinel URL needs the service name as its only path segment")]
    SentinelService,
}

/// A validated `RATE_LIMIT_STORE_URL`. Its `Debug` text never holds the credentials of the URL.
#[derive(Clone, PartialEq, Eq)]
pub enum ValkeyEndpoint {
    /// One server at a `redis://` URL.
    Direct(String),
    /// The master of `service` as the Sentinel `nodes` (each a `redis://` URL) report it.
    Sentinel {
        /// The Sentinel nodes.
        nodes: Vec<String>,
        /// The name of the monitored master.
        service: String,
    },
}

impl std::fmt::Debug for ValkeyEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Direct(url) => formatter
                .debug_tuple("Direct")
                .field(&redacted(url))
                .finish(),
            Self::Sentinel { nodes, service } => formatter
                .debug_struct("Sentinel")
                .field(
                    "nodes",
                    &nodes.iter().map(|node| redacted(node)).collect::<Vec<_>>(),
                )
                .field("service", service)
                .finish(),
        }
    }
}

/// `url` without the user and the password of its authority.
fn redacted(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.rsplit_once('@') {
            Some((_userinfo, host)) => format!("{scheme}://<redacted>@{host}"),
            None => url.to_owned(),
        },
        None => url.to_owned(),
    }
}

impl ValkeyEndpoint {
    /// Reads `redis://host[:port][/db]` or
    /// `redis+sentinel://[user]:password@host[:port],host[:port]/service`. The credentials of a
    /// Sentinel URL are those of the Sentinels and of the master they name.
    ///
    /// # Errors
    ///
    /// The [`InvalidValkeyUrl`] of the first part that is wrong.
    pub fn parse(url: &str) -> Result<Self, InvalidValkeyUrl> {
        if let Some(rest) = url.strip_prefix("redis+sentinel://") {
            return sentinel(rest);
        }
        if url.starts_with("redis://") && url.into_connection_info().is_ok() {
            return Ok(Self::Direct(url.to_owned()));
        }
        if url.starts_with("redis://") {
            return Err(InvalidValkeyUrl::Server);
        }
        Err(InvalidValkeyUrl::Scheme)
    }

    /// Opens a connection to the server, or to the master that Sentinel reports now.
    pub(super) async fn connect(&self) -> redis::RedisResult<MultiplexedConnection> {
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(CONNECTION_TIMEOUT)
            .set_response_timeout(RESPONSE_TIMEOUT);
        match self {
            Self::Direct(url) => {
                redis::Client::open(url.as_str())?
                    .get_multiplexed_async_connection_with_config(&config)
                    .await
            }
            Self::Sentinel { nodes, service } => {
                let mut client = SentinelClient::build(
                    nodes.clone(),
                    service.clone(),
                    master_connection_info(nodes),
                    SentinelServerType::Master,
                )?;
                client.get_async_connection_with_config(&config).await
            }
        }
    }
}

/// How to authenticate to the master that Sentinel names: the credentials of the node URLs, which
/// the deployment shares between the Sentinels and the servers. `None` when the URL has none.
fn master_connection_info(nodes: &[String]) -> Option<SentinelNodeConnectionInfo> {
    let info = nodes.first()?.as_str().into_connection_info().ok()?;
    let mut redis = info.redis;
    if redis.username.is_none() && redis.password.is_none() {
        return None;
    }
    redis.db = 0;
    Some(SentinelNodeConnectionInfo {
        tls_mode: None,
        redis_connection_info: Some(redis),
    })
}

fn sentinel(rest: &str) -> Result<ValkeyEndpoint, InvalidValkeyUrl> {
    let (authority, path) = rest
        .split_once('/')
        .ok_or(InvalidValkeyUrl::SentinelService)?;
    if path.is_empty() || path.contains('/') {
        return Err(InvalidValkeyUrl::SentinelService);
    }
    let (userinfo, hosts) = match authority.rsplit_once('@') {
        Some((userinfo, hosts)) if userinfo.contains(':') => (Some(userinfo), hosts),
        Some(_without_password) => return Err(InvalidValkeyUrl::SentinelNodes),
        None => (None, authority),
    };
    let nodes = hosts
        .split(',')
        .map(|text| node(userinfo, text))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ValkeyEndpoint::Sentinel {
        nodes,
        service: path.to_owned(),
    })
}

/// One `host[:port]` of the node list as a `redis://` URL that carries the shared credentials.
fn node(userinfo: Option<&str>, text: &str) -> Result<String, InvalidValkeyUrl> {
    let (host, port) = text
        .rsplit_once(':')
        .map_or((text, None), |(host, port)| (host, Some(port)));
    let port = port.map_or(Ok(DEFAULT_SENTINEL_PORT), str::parse::<u16>);
    match port {
        Ok(port) if !host.is_empty() && !host.contains(['@', '/', '?']) => {
            let credentials = userinfo.map_or_else(String::new, |userinfo| format!("{userinfo}@"));
            let url = format!("redis://{credentials}{host}:{port}");
            if url.as_str().into_connection_info().is_err() {
                return Err(InvalidValkeyUrl::SentinelNodes);
            }
            Ok(url)
        }
        _ => Err(InvalidValkeyUrl::SentinelNodes),
    }
}

#[cfg(test)]
mod tests;
