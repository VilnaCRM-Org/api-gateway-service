//! The public listener of the gateway: rustls with TLS 1.3 and 1.2, ALPN `h2` and `http/1.1`,
//! and a certificate that is replaced without a restart (FR-45, FR-67).
//!
//! The certificate lives in an [`ArcSwap`] behind a certificate resolver, so a handshake takes
//! whichever pair is current when it starts. [`watch_files`] polls the two files and replaces the
//! pair when their content changed and parses; a pair that does not parse is logged and the last
//! valid one stays in force. The requests that arrive on it are served by the pipeline
//! of Story 10.2 (`super::pipeline`).

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use axum::Router;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::serve::{Listener, ListenerExt as _, TapIo};
use iam_domain::ClientNetwork;
use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::crypto::aws_lc_rs::sign::any_supported_type;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use shared_application::http::Problem;
use shared_logging::{Dependency, DependencyFailure, ErrorKind, log_failure};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use super::edge::{Edge, EdgeLimits};
use crate::config::TlsFiles;

/// How often the certificate files are compared with the pair in force.
pub const RELOAD_INTERVAL: Duration = Duration::from_secs(1);

/// The metric of the certificate pairs that were not taken into use (Story 16.6).
pub const RELOAD_FAILURES_METRIC: &str = "tls_reload_failures_total";

/// How long a client may take to finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Pause after a failed `accept`, such as running out of file descriptors.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// Handshakes that are done and wait for the server to take them.
const COMPLETED_HANDSHAKES: usize = 128;

/// `type` of the problem of a gateway without a published snapshot.
pub const TYPE_IAM_STALE: &str = "/problems/iam_stale";

/// Why a certificate pair could not be used. No message contains key material.
#[derive(Debug, thiserror::Error)]
pub enum CertificateError {
    /// A file cannot be read.
    #[error("the {file} cannot be read: {source}")]
    Read {
        /// `certificate chain` or `private key`.
        file: &'static str,
        /// What the operating system reported.
        source: io::Error,
    },
    /// A file is not PEM of the expected kind.
    #[error("the {file} is not valid PEM: {source}")]
    Pem {
        /// `certificate chain` or `private key`.
        file: &'static str,
        /// What the PEM decoder reported.
        source: rustls_pki_types::pem::Error,
    },
    /// The certificate file holds no certificate.
    #[error("the certificate chain holds no certificate")]
    NoCertificate,
    /// The key is not usable or does not belong to the certificate.
    #[error("the private key cannot be used with the certificate chain: {0}")]
    Key(#[from] rustls::Error),
}

/// The bytes of the certificate and key files, as they were read; none of them, as in the default,
/// when a file could not be read.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PemPair {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl std::fmt::Debug for PemPair {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PemPair").finish_non_exhaustive()
    }
}

fn read_pair(files: &TlsFiles) -> Result<PemPair, CertificateError> {
    let read = |path: &std::path::Path, file| {
        std::fs::read(path).map_err(|source| CertificateError::Read { file, source })
    };
    Ok(PemPair {
        cert: read(&files.cert, "certificate chain")?,
        key: read(&files.key, "private key")?,
    })
}

fn parse_pair(pair: &PemPair) -> Result<CertifiedKey, CertificateError> {
    let chain = CertificateDer::pem_slice_iter(&pair.cert)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| CertificateError::Pem {
            file: "certificate chain",
            source,
        })?;
    if chain.is_empty() {
        return Err(CertificateError::NoCertificate);
    }
    let key = PrivateKeyDer::from_pem_slice(&pair.key).map_err(|source| CertificateError::Pem {
        file: "private key",
        source,
    })?;
    let certified = CertifiedKey::new(chain, any_supported_type(&key)?);
    certified.keys_match()?;
    Ok(certified)
}

/// Reads and parses the pair, and returns the bytes that [`watch_files`] compares later.
///
/// # Errors
///
/// Returns why a file cannot be read, is not PEM, holds no certificate, or holds a key that does
/// not match the certificate.
pub fn load_with_source(files: &TlsFiles) -> Result<(CertifiedKey, PemPair), CertificateError> {
    let pair = read_pair(files)?;
    let key = parse_pair(&pair)?;
    Ok((key, pair))
}

/// Reads and parses the pair.
///
/// # Errors
///
/// The errors of [`load_with_source`].
pub fn load_certified_key(files: &TlsFiles) -> Result<CertifiedKey, CertificateError> {
    load_with_source(files).map(|(key, _pair)| key)
}

/// The certificate resolver: it hands every handshake the pair in force.
#[derive(Debug)]
pub struct ReloadableCertificate {
    current: ArcSwap<CertifiedKey>,
}

impl ReloadableCertificate {
    /// A resolver that presents `key` until it is replaced.
    #[must_use]
    pub fn new(key: CertifiedKey) -> Self {
        Self {
            current: ArcSwap::from_pointee(key),
        }
    }

    /// Makes `key` the pair of every handshake that starts from now on.
    pub fn replace(&self, key: CertifiedKey) {
        self.current.store(Arc::new(key));
    }

    /// The pair in force.
    #[must_use]
    pub fn current(&self) -> Arc<CertifiedKey> {
        self.current.load_full()
    }
}

impl ResolvesServerCert for ReloadableCertificate {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current())
    }
}

/// The TLS configuration of the public listener: TLS 1.3 and 1.2 only, ALPN `h2` and `http/1.1`,
/// no client certificate.
///
/// # Errors
///
/// Returns the error of rustls when the provider supports none of the versions.
pub fn server_config(
    resolver: Arc<ReloadableCertificate>,
) -> Result<Arc<ServerConfig>, rustls::Error> {
    let provider = Arc::new(default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// What one look at the files found.
enum Checked {
    Unchanged,
    Replaced(CertifiedKey, Arc<PemPair>),
    Rejected(CertificateError, Arc<PemPair>),
}

/// What an unreadable file changes: nothing when `current` already is the unreadable pair, so the
/// failure is logged and counted once and not at every look.
fn unreadable(error: CertificateError, current: &PemPair) -> Checked {
    let nothing = PemPair::default();
    if nothing == *current {
        Checked::Unchanged
    } else {
        Checked::Rejected(error, Arc::new(nothing))
    }
}

fn check(files: &TlsFiles, current: &PemPair) -> Checked {
    let pair = match read_pair(files) {
        Ok(pair) if pair == *current => return Checked::Unchanged,
        Ok(pair) => Arc::new(pair),
        Err(error) => return unreadable(error, current),
    };
    match parse_pair(&pair) {
        Ok(key) => Checked::Replaced(key, pair),
        Err(error) => Checked::Rejected(error, pair),
    }
}

fn apply(
    resolver: &ReloadableCertificate,
    current: Arc<PemPair>,
    checked: Checked,
) -> Arc<PemPair> {
    match checked {
        Checked::Unchanged => current,
        Checked::Replaced(key, pair) => {
            resolver.replace(key);
            log_reloaded();
            pair
        }
        Checked::Rejected(error, pair) => {
            log_rejected(&error);
            pair
        }
    }
}

async fn reload(
    resolver: &ReloadableCertificate,
    files: &TlsFiles,
    current: Arc<PemPair>,
) -> Arc<PemPair> {
    let owned = files.clone();
    let seen = Arc::clone(&current);
    let outcome = tokio::task::spawn_blocking(move || check(&owned, &seen)).await;
    settle(resolver, current, outcome)
}

/// Applies what the blocking look at the files found; a look that panicked or was cancelled is
/// logged and leaves the pair in force.
fn settle(
    resolver: &ReloadableCertificate,
    current: Arc<PemPair>,
    outcome: Result<Checked, tokio::task::JoinError>,
) -> Arc<PemPair> {
    match outcome {
        Ok(checked) => apply(resolver, current, checked),
        Err(error) => {
            log_reload_failed(&error);
            current
        }
    }
}

/// Completes when the stop flag is set.
async fn stopped(mut stopping: watch::Receiver<bool>) {
    // log-policy: a flag without a sender means the same: stop
    drop(stopping.wait_for(|stopping| *stopping).await);
}

/// Replaces the pair of the resolver when the files change, until the stop flag is set.
///
/// The files are compared with `loaded` every `interval`. A pair that changed and parses becomes
/// the pair of every later handshake; one that cannot be read or does not parse is logged and
/// counted once and leaves the last valid pair in force.
pub async fn watch_files(
    resolver: Arc<ReloadableCertificate>,
    files: TlsFiles,
    loaded: PemPair,
    interval: Duration,
    shutdown: watch::Receiver<bool>,
) {
    let mut current = Arc::new(loaded);
    loop {
        tokio::select! {
            () = stopped(shutdown.clone()) => return,
            () = tokio::time::sleep(interval) => {}
        }
        current = reload(&resolver, &files, current).await;
    }
}

/// Accepts TCP connections, runs their TLS handshakes concurrently and hands the finished ones to
/// the server, so that a slow client delays nobody.
#[derive(Debug)]
pub struct TlsListener {
    completed: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    /// Starts accepting on `listener` with `config`. The accept task ends when this value is
    /// dropped, which closes the socket.
    ///
    /// # Errors
    ///
    /// Returns the error of reading the local address of the socket.
    pub fn new(listener: TcpListener, config: Arc<ServerConfig>) -> io::Result<Self> {
        Self::with_edge(
            listener,
            config,
            Edge::new(EdgeLimits::default(), false, None),
        )
    }

    /// [`TlsListener::new`] for an edge that may require a Proxy Protocol v2 header before the TLS
    /// handshake (Story 10.9): the address of the header is the peer address of the connection,
    /// and a connection without a valid header is closed.
    ///
    /// # Errors
    ///
    /// Returns the error of reading the local address of the socket.
    pub fn with_edge(
        listener: TcpListener,
        config: Arc<ServerConfig>,
        edge: Edge,
    ) -> io::Result<Self> {
        let local = listener.local_addr()?;
        let (sender, completed) = mpsc::channel(COMPLETED_HANDSHAKES);
        let acceptor = TlsAcceptor::from(config);
        tokio::spawn(accept_loop(listener, acceptor, sender, edge));
        Ok(Self { completed, local })
    }
}

type Handshake = (TlsStream<TcpStream>, SocketAddr);

async fn accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    sender: mpsc::Sender<Handshake>,
    edge: Edge,
) {
    loop {
        tokio::select! {
            () = sender.closed() => return,
            accepted = listener.accept() => accept_one(accepted, &acceptor, &sender, &edge).await,
        }
    }
}

async fn accept_one(
    accepted: io::Result<(TcpStream, SocketAddr)>,
    acceptor: &TlsAcceptor,
    sender: &mpsc::Sender<Handshake>,
    edge: &Edge,
) {
    match accepted {
        Ok((stream, peer)) => {
            set_no_delay(&stream);
            let secured = handshake(acceptor.clone(), stream, peer, sender.clone(), edge.clone());
            tokio::spawn(secured);
        }
        Err(error) => {
            log_accept_failed(&error);
            tokio::time::sleep(ACCEPT_BACKOFF).await;
        }
    }
}

/// Turns Nagle's algorithm off on an accepted socket, so that a response head or a small body frame
/// leaves at once instead of waiting for the client's delayed acknowledgement.
pub fn set_no_delay(stream: &TcpStream) {
    log_no_delay(stream.set_nodelay(true));
}

/// A plain TCP listener whose accepted sockets have `TCP_NODELAY` set before they are served.
pub type NoDelayListener = TapIo<TcpListener, fn(&mut TcpStream)>;

/// Wraps `listener` so that every socket it accepts has `TCP_NODELAY` set.
pub fn without_delay(listener: TcpListener) -> NoDelayListener {
    let tap: fn(&mut TcpStream) = tap_no_delay;
    listener.tap_io(tap)
}

fn tap_no_delay(stream: &mut TcpStream) {
    set_no_delay(stream);
}

/// The client address of a connection: the one its Proxy Protocol header names when the edge
/// requires the header, `None` (the connection is closed) when the header is missing or invalid.
async fn client_of(stream: &mut TcpStream, peer: SocketAddr, edge: &Edge) -> Option<SocketAddr> {
    if !edge.proxy_protocol() {
        return Some(peer);
    }
    edge.client_behind(stream, peer).await
}

async fn handshake(
    acceptor: TlsAcceptor,
    mut stream: TcpStream,
    peer: SocketAddr,
    sender: mpsc::Sender<Handshake>,
    edge: Edge,
) {
    let Some(peer) = client_of(&mut stream, peer, &edge).await else {
        return;
    };
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
        // log-policy: the receiver is gone only when the service stops
        Ok(Ok(secured)) => drop(sender.send((secured, peer)).await),
        Ok(Err(error)) => log_handshake_failed(peer, &error),
        Err(_elapsed) => log_handshake_timed_out(peer),
    }
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.completed.recv().await {
            Some(connection) => connection,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

/// The router of a public listener that has no proof of freshness to serve with: every request is
/// answered with 503 `iam_stale` and `Retry-After: 1`, because nothing is proven current.
pub fn stale_router() -> Router {
    Router::new().fallback(iam_stale)
}

async fn iam_stale() -> Response {
    stale_response("No policy snapshot is published yet.")
}

/// 503 `iam_stale` with `Retry-After: 1`.
pub fn stale_response(detail: &'static str) -> Response {
    let problem = Problem {
        r#type: TYPE_IAM_STALE,
        ..Problem::new(StatusCode::SERVICE_UNAVAILABLE).with_detail(detail)
    };
    let mut response = problem.into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn log_reloaded() {
    tracing::info!("gateway certificate reloaded");
}

fn log_rejected(error: &CertificateError) {
    let metric = RELOAD_FAILURES_METRIC;
    let message = "gateway certificate reload failed, the last valid pair stays in force";
    let failure =
        DependencyFailure::caused_by("tls.reload_certificate", Dependency::FileSystem, error)
            .or_kind(ErrorKind::InvalidData);
    log_failure!(ERROR, failure, message; metric);
}

fn log_reload_failed(error: &tokio::task::JoinError) {
    let metric = RELOAD_FAILURES_METRIC;
    let failure =
        DependencyFailure::caused_by("tls.reload_certificate", Dependency::Process, error)
            .or_kind(ErrorKind::Panic);
    log_failure!(ERROR, failure, "gateway certificate reload task failed"; metric);
}

fn log_no_delay(result: io::Result<()>) {
    if let Err(error) = result {
        log_no_delay_failed(&error);
    }
}

fn log_no_delay_failed(error: &io::Error) {
    let reason = error.kind();
    tracing::debug!(%reason, "TCP_NODELAY could not be set on an accepted socket");
}

fn log_accept_failed(error: &io::Error) {
    let failure = DependencyFailure::caused_by("connection.accept", Dependency::Client, error);
    log_failure!(WARN, failure, "accepting a connection failed");
}

fn log_handshake_failed(peer: SocketAddr, error: &io::Error) {
    let (peer_network, reason) = (ClientNetwork::from(peer.ip()), error.kind());
    tracing::debug!(%peer_network, %reason, "TLS handshake failed");
}

fn log_handshake_timed_out(peer: SocketAddr) {
    let peer_network = ClientNetwork::from(peer.ip());
    tracing::debug!(%peer_network, "TLS handshake timed out");
}

#[cfg(test)]
mod tests;
