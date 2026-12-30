//! The public server of the gateway with connection shedding (Story 15.1, FR-85).
//!
//! NLB deregistration never moves an established connection, so a pod that fails readiness must
//! push its clients to other pods itself. [`serve`] is the accept loop of the public listener:
//! while the shedding flag of the pod is set, an HTTP/2 connection receives `GOAWAY` (hyper's
//! graceful shutdown of the connection, which lets its streams finish) and an HTTP/1.1 response
//! carries `Connection: close`, which ends the connection after it. A connection that arrives
//! while the pod sheds is served; it is told to leave with its first response. When the service
//! stops, every connection is shut down gracefully and the loop returns once they ended.

use std::io;
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::header::CONNECTION;
use axum::http::{HeaderMap, HeaderValue, Version};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::serve::Listener;
use hyper::body::{Frame, SizeHint};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use iam_domain::ClientNetwork;
use shared_domain::BoxError;
use shared_logging::failure::scrubbed_chain;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tower::util::MapRequest;

use super::edge::client_address::PeerRule;
use super::edge::framing::{Scanned, WireFraming};
use super::edge::{Edge, EdgeLimits, SubjectClaims};
use super::pipeline::{ClientAddress, rate_key};

/// The two flags that steer the connections of a server.
#[derive(Debug, Clone)]
pub struct ConnectionSignals {
    /// Set when the service stops: no connection is accepted and every one is shut down.
    pub stopping: watch::Receiver<bool>,
    /// Set while the pod is not ready: every connection is told to go to another pod.
    pub shedding: watch::Receiver<bool>,
}

impl ConnectionSignals {
    /// Signals over the stop flag and the shedding flag of the pod; without one, the server never
    /// sheds.
    #[must_use]
    pub fn new(stopping: watch::Receiver<bool>, shedding: Option<watch::Receiver<bool>>) -> Self {
        Self {
            stopping,
            shedding: shedding.unwrap_or_else(|| watch::channel(false).1),
        }
    }
}

/// Whether a connection speaks HTTP/2, learned from its requests, and the wake-up of the task that
/// waits for it.
#[derive(Debug, Default)]
struct Protocol {
    http2: AtomicBool,
    marked: Notify,
}

impl Protocol {
    fn mark_http2(&self) {
        self.http2.store(true, Ordering::Release);
        self.marked.notify_one();
    }

    /// Completes once a request of the connection used HTTP/2.
    async fn is_http2(&self) {
        while !self.http2.load(Ordering::Acquire) {
            self.marked.notified().await;
        }
    }
}

/// What the middleware of a connection reads.
#[derive(Debug, Clone)]
struct ShedState {
    shedding: watch::Receiver<bool>,
    protocol: Arc<Protocol>,
}

/// The requests a connection carried so far, which the edge reads to retire a connection that
/// carries too many of them.
#[derive(Debug, Clone, Default)]
struct RequestCount(Arc<AtomicU64>);

impl RequestCount {
    fn record(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    fn seen(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// What a connection hands each of its requests as extensions: the middleware of the server reads
/// the first two, the pipeline the last three.
#[derive(Debug, Clone)]
struct ConnectionContext {
    shed: ShedState,
    requests: RequestCount,
    clients: Clients,
    wire: Arc<WireFraming>,
}

/// Whose requests a connection carries.
#[derive(Debug, Clone)]
enum Clients {
    /// Those of one client: every request has its address and shares the claims of the connection.
    One {
        rule: PeerRule,
        claims: Arc<SubjectClaims>,
    },
    /// Those of many clients behind the edge proxy: every request has the address that its header
    /// names and claims of its own.
    Many { rule: PeerRule, edge: Arc<Edge> },
}

impl Clients {
    /// The address of the client of a request with `headers`, without the header that named it,
    /// and the claims of the request.
    fn of(&self, headers: &mut HeaderMap) -> (ClientAddress, Arc<SubjectClaims>) {
        match self {
            Self::One { rule, claims } => (client_of(rule, headers), Arc::clone(claims)),
            Self::Many { rule, edge } => {
                let client = client_of(rule, headers);
                (client, edge.request_claims(rate_key(client.ip())))
            }
        }
    }
}

/// The client of a request, noted for the access record when the gateway reads the address from a
/// header.
fn client_of(rule: &PeerRule, headers: &mut HeaderMap) -> ClientAddress {
    let client = ClientAddress::from(rule.take(headers));
    if rule.reads_header() {
        client.recorded()
    } else {
        client
    }
}

/// The claims that a request of the edge proxy's pool keeps until its response ended. A request on
/// a connection of its client has none, because its claims last as long as the connection.
#[derive(Debug, Clone)]
struct InFlight {
    _claims: Arc<SubjectClaims>,
}

impl ConnectionContext {
    fn attach<B>(&self, mut request: axum::http::Request<B>) -> axum::http::Request<B> {
        let (client, claims) = self.clients.of(request.headers_mut());
        let extensions = request.extensions_mut();
        if let Clients::Many { .. } = &self.clients {
            extensions.insert(InFlight {
                _claims: Arc::clone(&claims),
            });
        }
        extensions.insert(self.shed.clone());
        extensions.insert(self.requests.clone());
        extensions.insert(client);
        extensions.insert(claims);
        extensions.insert(Arc::clone(&self.wire));
        request
    }
}

/// Records the protocol of the connection and, while the pod sheds, adds `Connection: close` to
/// the responses of HTTP/1.1.
async fn close_on_shed(request: Request, next: Next) -> Response {
    let state = request.extensions().get::<ShedState>().cloned();
    let http2 = request.version() == Version::HTTP_2;
    if http2 && let Some(state) = state.as_ref() {
        state.protocol.mark_http2();
    }
    let mut response = next.run(request).await;
    if !http2 && state.is_some_and(|state| *state.shedding.borrow()) {
        response
            .headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

/// A response body that holds the claims of its request until it is dropped.
struct HeldBody {
    body: Body,
    _claims: InFlight,
}

impl HttpBody for HeldBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// Keeps the claims of a request until its response ended, so that a request is in flight for as
/// long as its body is.
async fn hold_claims(request: Request, next: Next) -> Response {
    let claims = request.extensions().get::<InFlight>().cloned();
    let response = next.run(request).await;
    match claims {
        Some(claims) => response.map(|body| {
            Body::new(HeldBody {
                body,
                _claims: claims,
            })
        }),
        None => response,
    }
}

/// Counts the requests of a connection.
async fn count_requests(request: Request, next: Next) -> Response {
    if let Some(requests) = request.extensions().get::<RequestCount>() {
        requests.record();
    }
    next.run(request).await
}

/// The router of every connection: the middleware layers are applied here once, when the server
/// starts, and each connection only attaches its [`ConnectionContext`] to its requests.
fn layered(router: Router) -> Router {
    router
        .layer(middleware::from_fn(hold_claims))
        .layer(middleware::from_fn(close_on_shed))
        .layer(middleware::from_fn(count_requests))
}

/// Completes when the stop flag is set or its sender is gone.
async fn stopped(mut stopping: watch::Receiver<bool>) {
    // log-policy: a flag without a sender means the same: stop
    drop(stopping.wait_for(|stopping| *stopping).await);
}

/// Completes when the pod starts to shed; never when its flag is gone.
async fn shed(shedding: &mut watch::Receiver<bool>) {
    // log-policy: a flag without a sender is never set, which is no failure
    if shedding.wait_for(|shedding| *shedding).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Completes when the connection must be shut down gracefully: the service stops, or the pod
/// sheds and the connection speaks HTTP/2. An HTTP/1.1 connection is not shut down at the signal:
/// its next response carries `Connection: close` instead, so no request meets a closed socket.
async fn leave(signals: &mut ConnectionSignals, protocol: &Protocol) {
    tokio::select! {
        () = stopped(signals.stopping.clone()) => {}
        () = async {
            shed(&mut signals.shedding).await;
            protocol.is_http2().await;
        } => {}
    }
}

fn log_ended(result: &Result<(), BoxError>) {
    if let Err(error) = result {
        log_failed(error);
    }
}

/// A client that goes away is routine, so the entry is for development only.
fn log_failed(error: &BoxError) {
    let reason = scrubbed_chain(error.as_ref());
    tracing::debug!(reason, "a connection ended with an error");
}

/// Completes when the connection must end because of its age or, unless it is one of the edge
/// proxy's pool, because of the requests it carried.
async fn retire(edge: &Edge, pooled: bool, requests: &RequestCount) {
    if pooled {
        edge.retire_pooled().await;
    } else {
        edge.retire(|| requests.seen()).await;
    }
}

/// Serves one connection until it ends, until the service stops, or until the edge retires it: a
/// connection that reached its age, or carries too many requests too fast, is shut down
/// gracefully, which sends `GOAWAY` on HTTP/2 and lets its streams finish.
async fn connection<Io>(
    io: Io,
    router: Router,
    context: ConnectionContext,
    mut signals: ConnectionSignals,
    edge: &Edge,
) where
    Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let protocol = Arc::clone(&context.shed.protocol);
    let requests = context.requests.clone();
    let pooled = matches!(context.clients, Clients::Many { .. });
    let service = MapRequest::new(router, move |request| context.attach(request));
    let mut builder = Builder::new(TokioExecutor::new());
    edge.tune(&mut builder);
    let mut served = pin!(
        builder.serve_connection_with_upgrades(TokioIo::new(io), TowerToHyperService::new(service))
    );
    tokio::select! {
        result = served.as_mut() => return log_ended(&result),
        () = leave(&mut signals, &protocol) => served.as_mut().graceful_shutdown(),
        () = retire(edge, pooled, &requests) => served.as_mut().graceful_shutdown(),
    }
    log_ended(&served.await);
}

/// The client address of a connection whose Proxy Protocol header this server reads: the address
/// the header names, or `None` (the connection is closed) when the header is missing or invalid.
async fn resolve_peer<Io>(io: &mut Io, peer: SocketAddr, edge: &Edge) -> Option<SocketAddr>
where
    Io: tokio::io::AsyncRead + Unpin,
{
    if !edge.header_in_serve() {
        return Some(peer);
    }
    edge.client_behind(io, peer).await
}

fn log_refused(peer: SocketAddr) {
    let peer_network = ClientNetwork::from(peer.ip());
    tracing::debug!(%peer_network, "connection refused: the client address holds too many connections");
}

/// Admits one accepted connection and serves it: the Proxy Protocol header is read first when
/// this server reads it, then the client address takes a slot among its connections; at its limit
/// the connection is closed without a byte.
async fn admit_and_serve<Io>(
    mut io: Io,
    peer: SocketAddr,
    router: Router,
    signals: ConnectionSignals,
    edge: Edge,
) where
    Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let Some(peer) = resolve_peer(&mut io, peer, &edge).await else {
        return;
    };
    let rule = edge.rule_of(peer);
    let slot = if rule.is_pooled() {
        edge.admit_to_pool(peer.ip().to_canonical())
    } else {
        edge.admit(rate_key(peer.ip()))
    };
    let Some(_slot) = slot else {
        return log_refused(peer);
    };
    let clients = if rule.is_pooled() {
        Clients::Many {
            rule,
            edge: Arc::new(edge.clone()),
        }
    } else {
        Clients::One {
            rule,
            claims: edge.claims(),
        }
    };
    let (io, wire) = Scanned::new(io);
    let context = ConnectionContext {
        shed: ShedState {
            shedding: signals.shedding.clone(),
            protocol: Arc::new(Protocol::default()),
        },
        requests: RequestCount::default(),
        clients,
        wire,
    };
    connection(io, router, context, signals, &edge).await;
}

/// [`serve_with_edge`] over the default limits of the edge, without Proxy Protocol and without
/// jitter of the connection age.
///
/// # Errors
///
/// Never fails: an `accept` that fails is retried by the listener itself.
pub async fn serve<L>(listener: L, router: Router, signals: ConnectionSignals) -> io::Result<()>
where
    L: Listener,
    L::Addr: Into<SocketAddr>,
{
    let edge = Edge::new(EdgeLimits::default(), false, None);
    serve_with_edge(listener, router, signals, edge).await
}

/// Serves `router` on the connections of `listener` within the limits of `edge` (Story 10.9).
///
/// It accepts until the stop flag is set, then waits for the connections to end. Every request
/// carries the address of its client as a [`ClientAddress`] extension, and the subjects its
/// connection claims as an `Arc<SubjectClaims>`.
///
/// # Errors
///
/// Never fails: an `accept` that fails is retried by the listener itself.
pub async fn serve_with_edge<L>(
    mut listener: L,
    router: Router,
    signals: ConnectionSignals,
    edge: Edge,
) -> io::Result<()>
where
    L: Listener,
    L::Addr: Into<SocketAddr>,
{
    let router = layered(router);
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = stopped(signals.stopping.clone()) => break,
            (io, address) = listener.accept() => {
                let peer: SocketAddr = address.into();
                connections.spawn(admit_and_serve(
                    io,
                    peer,
                    router.clone(),
                    signals.clone(),
                    edge.clone(),
                ));
            }
        }
        while connections.try_join_next().is_some() {}
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
    Ok(())
}

#[cfg(test)]
mod tests;
