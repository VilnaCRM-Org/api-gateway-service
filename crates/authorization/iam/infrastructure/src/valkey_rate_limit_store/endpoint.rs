//! Where the Valkey store connects: one server, or the master that Sentinel names.

use std::time::Duration;

use redis::aio::MultiplexedConnection;
use redis::sentinel::{
    SentinelClient, SentinelClientBuilder, SentinelNodeConnectionInfo, SentinelServerType,
};
use redis::{
    AsyncConnectionConfig, IntoConnectionInfo as _, RedisConnectionInfo, TlsCertificates, TlsMode,
};
use rustls::crypto::aws_lc_rs::default_provider;
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject as _;

/// The port Sentinel listens on when a node of `redis+sentinel://` names none.
const DEFAULT_SENTINEL_PORT: u16 = 26379;

/// The longest the store waits to open a connection, a Sentinel lookup included. It is above the
/// second after which the resolver of the chart (`RES_OPTIONS`) sends a lost DNS packet again.
const CONNECTION_TIMEOUT: Duration = Duration::from_millis(1500);

/// The longest the store waits for the reply to one command, so a connection that hangs fails by
/// itself even when nobody drops the call; the application bounds each call far below it.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The URL does not name a Valkey server or a Sentinel group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidValkeyUrl {
    /// The scheme is none of `redis`, `rediss`, `redis+sentinel` and `rediss+sentinel`.
    #[error("the scheme must be redis://, rediss://, redis+sentinel:// or rediss+sentinel://")]
    Scheme,
    /// A `redis://` or `rediss://` URL that the client cannot read.
    #[error("the URL does not name a server")]
    Server,
    /// A Sentinel URL without a node list, with a node that has no host or a bad port.
    #[error("the Sentinel URL needs host[:port] nodes separated by commas")]
    SentinelNodes,
    /// A Sentinel URL without the name of the monitored service, or with more.
    #[error("the Sentinel URL needs the service name as its only path segment")]
    SentinelService,
    /// A URL with the `#insecure` fragment, which the client reads as "do not verify the
    /// certificate of the server".
    #[error("the URL must not carry the #insecure fragment: the certificate is always verified")]
    Insecure,
}

/// The file of `RATE_LIMIT_STORE_CA_FILE` holds no PEM certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidValkeyCa {
    /// A block of the file is not a readable PEM certificate.
    #[error("the file holds a block that is not a PEM certificate")]
    Unreadable,
    /// The file holds no certificate at all.
    #[error("the file holds no PEM certificate")]
    Empty,
}

/// The PEM certificates that anchor the trust of a `rediss://` or `rediss+sentinel://` endpoint,
/// instead of the trust store of the host.
#[derive(Clone, PartialEq, Eq)]
pub struct ValkeyCaCertificates(Vec<u8>);

impl ValkeyCaCertificates {
    /// Checks that `pem` holds at least one certificate and nothing else that is unreadable.
    ///
    /// # Errors
    ///
    /// [`InvalidValkeyCa::Unreadable`] for a block that is not a certificate and
    /// [`InvalidValkeyCa::Empty`] for no certificate.
    pub fn from_pem(pem: &[u8]) -> Result<Self, InvalidValkeyCa> {
        let mut roots = rustls::RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(pem) {
            let certificate = certificate.map_err(|_unreadable| InvalidValkeyCa::Unreadable)?;
            roots
                .add(certificate)
                .map_err(|_unusable| InvalidValkeyCa::Unreadable)?;
        }
        if roots.is_empty() {
            return Err(InvalidValkeyCa::Empty);
        }
        Ok(Self(pem.to_vec()))
    }

    fn certificates(&self) -> TlsCertificates {
        TlsCertificates {
            client_tls: None,
            root_cert: Some(self.0.clone()),
        }
    }
}

impl std::fmt::Debug for ValkeyCaCertificates {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ValkeyCaCertificates")
            .field("pem_bytes", &self.0.len())
            .finish()
    }
}

/// The scheme of a URL that is read over TLS.
const TLS_SCHEME: &str = "rediss";

/// A validated `RATE_LIMIT_STORE_URL`. Its `Debug` text never holds the credentials of the URL.
#[derive(Clone, PartialEq, Eq)]
pub enum ValkeyEndpoint {
    /// One server at a `redis://` or `rediss://` URL.
    Direct(String),
    /// The master of `service` as the Sentinel `nodes` (each a `redis://` or `rediss://` URL)
    /// report it.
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
    /// Reads `redis://host[:port][/db]`, `rediss://host[:port][/db]` (TLS) or
    /// `redis+sentinel://[user]:password@host[:port],host[:port]/service`, and
    /// `rediss+sentinel://` for Sentinels and servers that speak TLS. The credentials of a
    /// Sentinel URL are those of the Sentinels and of the master they name.
    ///
    /// # Errors
    ///
    /// The [`InvalidValkeyUrl`] of the first part that is wrong.
    pub fn parse(url: &str) -> Result<Self, InvalidValkeyUrl> {
        if disables_verification(url) {
            return Err(InvalidValkeyUrl::Insecure);
        }
        if let Some(rest) = url.strip_prefix("redis+sentinel://") {
            return sentinel(rest, "redis");
        }
        if let Some(rest) = url.strip_prefix("rediss+sentinel://") {
            return sentinel(rest, TLS_SCHEME);
        }
        if url.starts_with("redis://") || url.starts_with("rediss://") {
            return if url.into_connection_info().is_ok() {
                Ok(Self::Direct(url.to_owned()))
            } else {
                Err(InvalidValkeyUrl::Server)
            };
        }
        Err(InvalidValkeyUrl::Scheme)
    }

    /// Whether the endpoint speaks TLS, so that `RATE_LIMIT_STORE_CA_FILE` applies to it.
    #[must_use]
    pub fn is_tls(&self) -> bool {
        match self {
            Self::Direct(url) => is_tls_url(url),
            Self::Sentinel { nodes, .. } => nodes.first().is_some_and(|node| is_tls_url(node)),
        }
    }

    /// Opens a connection to the server, or to the master that Sentinel reports now. `ca`
    /// replaces the trust store of the host for a TLS endpoint and is ignored for a plain one.
    pub(super) async fn connect(
        &self,
        ca: Option<&ValkeyCaCertificates>,
    ) -> redis::RedisResult<MultiplexedConnection> {
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(CONNECTION_TIMEOUT))
            .set_response_timeout(Some(RESPONSE_TIMEOUT));
        match self {
            Self::Direct(url) => {
                direct_client(url, ca)?
                    .get_multiplexed_async_connection_with_config(&config)
                    .await
            }
            Self::Sentinel { nodes, service } => {
                let mut client = if self.is_tls() {
                    tls_sentinel_client(nodes, service, ca)?
                } else {
                    SentinelClient::build(
                        nodes.clone(),
                        service.clone(),
                        master_credentials(nodes).map(|credentials| {
                            SentinelNodeConnectionInfo::default()
                                .set_redis_connection_info(credentials)
                        }),
                        SentinelServerType::Master,
                    )?
                };
                client.get_async_connection_with_config(&config).await
            }
        }
    }
}

/// Whether the client would read `url`, a direct URL or a Sentinel URL with its nodes, as a request
/// to skip the verification of the certificate: it does so for the fragment `insecure`.
fn disables_verification(url: &str) -> bool {
    url.split_once('#')
        .is_some_and(|(_address, fragment)| fragment.eq_ignore_ascii_case("insecure"))
}

fn is_tls_url(url: &str) -> bool {
    url.strip_prefix(TLS_SCHEME)
        .is_some_and(|rest| rest.starts_with("://"))
}

/// rustls needs a process-wide crypto provider before the redis client builds its configuration;
/// the gateway uses `aws-lc-rs` everywhere else, so it is the one installed.
fn install_crypto_provider() {
    if let Err(_already_installed) = default_provider().install_default() {
        // Another caller installed one first; the process keeps that one.
    }
}

fn direct_client(
    url: &str,
    ca: Option<&ValkeyCaCertificates>,
) -> redis::RedisResult<redis::Client> {
    if !is_tls_url(url) {
        return redis::Client::open(url);
    }
    install_crypto_provider();
    ca.map_or_else(
        || redis::Client::open(url),
        |ca| redis::Client::build_with_tls(url, ca.certificates()),
    )
}

/// A Sentinel client that reaches the Sentinels and the master over TLS, verified against `ca`
/// or the trust store of the host, with the credentials of the node URLs for both.
fn tls_sentinel_client(
    nodes: &[String],
    service: &str,
    ca: Option<&ValkeyCaCertificates>,
) -> redis::RedisResult<SentinelClient> {
    install_crypto_provider();
    let infos = nodes
        .iter()
        .map(|node| node.as_str().into_connection_info())
        .collect::<redis::RedisResult<Vec<_>>>()?;
    let credentials = infos.first().map(|info| info.redis_settings().clone());
    let addresses = infos.into_iter().map(|info| info.addr().clone());
    let master = SentinelServerType::Master;
    let mut builder = SentinelClientBuilder::new(addresses, service, master)?
        .set_client_to_sentinel_tls_mode(TlsMode::Secure)
        .set_client_to_redis_tls_mode(TlsMode::Secure);
    if let Some(username) = credentials.as_ref().and_then(RedisConnectionInfo::username) {
        builder = builder
            .set_client_to_sentinel_username(username)
            .set_client_to_redis_username(username);
    }
    if let Some(password) = credentials.as_ref().and_then(RedisConnectionInfo::password) {
        builder = builder
            .set_client_to_sentinel_password(password)
            .set_client_to_redis_password(password);
    }
    if let Some(ca) = ca {
        builder = builder
            .set_client_to_sentinel_certificates(ca.certificates())
            .set_client_to_redis_certificates(ca.certificates());
    }
    builder.build()
}

/// How to authenticate to the master that Sentinel names: the credentials of the node URLs, which
/// the deployment shares between the Sentinels and the servers. `None` when the URL has none.
fn master_credentials(nodes: &[String]) -> Option<RedisConnectionInfo> {
    let info = nodes.first()?.as_str().into_connection_info().ok()?;
    let redis = info.redis_settings();
    if redis.username().is_none() && redis.password().is_none() {
        return None;
    }
    Some(redis.clone().set_db(0))
}

fn sentinel(rest: &str, scheme: &str) -> Result<ValkeyEndpoint, InvalidValkeyUrl> {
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
        .map(|text| node(scheme, userinfo, text))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ValkeyEndpoint::Sentinel {
        nodes,
        service: path.to_owned(),
    })
}

/// One `host[:port]` of the node list as a `scheme://` URL that carries the shared credentials.
fn node(scheme: &str, userinfo: Option<&str>, text: &str) -> Result<String, InvalidValkeyUrl> {
    let (host, port) = text
        .rsplit_once(':')
        .map_or((text, None), |(host, port)| (host, Some(port)));
    let port = port.map_or(Ok(DEFAULT_SENTINEL_PORT), str::parse::<u16>);
    match port {
        Ok(port) if !host.is_empty() && !host.contains(['@', '/', '?']) => {
            let credentials = userinfo.map_or_else(String::new, |userinfo| format!("{userinfo}@"));
            let url = format!("{scheme}://{credentials}{host}:{port}");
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
