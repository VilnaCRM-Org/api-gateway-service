//! `HyperUpstreamForwarder`: the adapter of the `UpstreamForwarder` port that hands an authorized
//! request to an endpoint of its upstream (FR-59, FR-87, architecture section 4.4).
//!
//! The adapter lives in the composition root under the ADR 0023 fallback, because it owns the
//! streamed request body and the timers, which may use `tokio` and `hyper` directly.
//!
//! What it does in its first form (Story 10.3):
//!
//! - the endpoint comes from the [`EndpointSelector`] over the endpoints that the directory offers
//!   for the Service of the upstream, with the requests this forwarder has in flight to each;
//! - the connection is pooled: HTTP/1.1 keep-alive, or one cleartext HTTP/2 connection per
//!   endpoint, by the `protocol` of the upstream;
//! - the connect timeout applies here with `tokio::time`, around the connector;
//! - the request body is streamed under the body limit of the route, and a declared length above
//!   it is refused before any connection is made;
//! - the response is relayed as it arrives, without buffering, and hop-by-hop headers are removed
//!   from the request and from the response.
//!
//! What it adds in Story 10.5 (FR-66):
//!
//! - the timeouts: the response headers (10 seconds, 30 for a GraphQL route) and the whole request
//!   (60 seconds, none for a streaming route), each overridable by the upstream and the route;
//! - at most one retry, to another endpoint, of a request that provably was not sent or of an
//!   idempotent request that the route allows to retry, within the retry budget of the upstream
//!   (the rules are `RetryRule` and `RetryBudget` of the domain);
//! - passive outlier ejection of an endpoint after consecutive connect errors or 5xx responses
//!   (`OutlierRule`), which the choice of the endpoint honours;
//! - the `concurrencyLimit` of the upstream, which fails fast with 503 `upstream_overloaded` and is
//!   held until the response body ends.
//!
//! What it adds in Story 5.4 of issue #27 (ADR 0034):
//!
//! - a request of a federated route goes to the federation router of `GATEWAY_ROUTER_URL` instead
//!   of the endpoints of its upstream's Service, over pooled keep-alive HTTP/1.1 connections; the
//!   upstream still supplies the timeouts, the limits and `forwardCredentials`. Without a router
//!   such a request has no endpoint and is answered 502.
//!
//! What it adds in Story 9.2 of issue #27:
//!
//! - the hop to the router speaks the protocol of `GATEWAY_ROUTER_PROTOCOL` (`http1`, the default,
//!   or `h2c`) and its pool keeps at most `GATEWAY_ROUTER_POOL_IDLE` idle connections per host
//!   (see [`RouterTransport`]); the Hive Router spike found no Unix-domain-socket listener, so
//!   the hop stays on loopback TCP.
//!
//! What it adds in Story 8.8 of issue #27:
//!
//! - a request of a federated route asks for `Accept-Encoding: identity` whatever the client
//!   accepts, so the router spends no CPU on compression and the gateway compresses the response
//!   once, at the edge.
//!
//! What it adds in Story 8.6 of issue #27:
//!
//! - a request of a federated route that bypasses the router (an operation that one subgraph
//!   answers alone) goes to the endpoints of the Service of the upstream that subgraph is bound
//!   to, over that upstream's protocol, like the request of any other route; it still asks for
//!   `Accept-Encoding: identity`.
//!
//! What it adds in Story 5.7 of issue #27:
//!
//! - [`HyperUpstreamForwarder::router_ready`] asks the router for its readiness over a
//!   pooled HTTP/1.1 client of its own (always HTTP/1.1, whatever `GATEWAY_ROUTER_PROTOCOL` says,
//!   with its own connect timeout and no idle limit, so not the pool of the federated requests),
//!   for the readiness of the pod.
//!
//! What it adds in Story 11.1 (FR-61):
//!
//! - [`HyperUpstreamForwarder::forward_upgrade`] sends the WebSocket upgrade of a request that
//!   carries the registration of its stream to an endpoint chosen like any other, answers the
//!   client `101` and splices both upgraded connections;
//! - an SSE response of a registered stream is relayed unbuffered under the registration of its
//!   stream, which ends the body when the stream is closed.

use std::borrow::Borrow;
use std::error::Error as StdError;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{ACCEPT_ENCODING, CONTENT_LENGTH};
use axum::http::request::Parts;
use axum::http::uri::{Authority, Parts as UriParts, PathAndQuery, Scheme};
use axum::http::{HeaderMap, HeaderValue, Method, Uri, Version};
use axum::response::Response;
use hyper::body::Incoming;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use iam_application::EndpointView;
use iam_domain::endpoint::selector::{Candidate, DEFAULT_SPILL_THRESHOLD};
use iam_domain::{
    Delivery, EndpointConditions, EndpointParts, EndpointSelector, ForwardError, HttpMethod,
    OutlierRule, RequestBody, RetryCase, RetryRule, Rng, UpstreamEndpoint, UpstreamForwarder,
    UpstreamProtocol, UpstreamTarget,
};
use tokio::time::Instant;
use tower::Service;

use self::failure::{Attempt, Classified, classify, log_attempt, log_late, unattempted};
pub use self::observe::Accepted;
use self::observe::{Residence, ZoneTally};
use self::payload::{Payload, ReplayBody};
use self::registry::{Permit, Registry};
use self::relay::RelayBody;
use self::shared::SharedMap;
pub use self::stream::{Tunnel, TunnelSlot, tunnel};
use self::stream::{guarded, opens_websocket};
use crate::bootstrap::gateway::streams::StreamHandle;

mod failure;
mod observe;
pub(super) mod payload;
mod readiness;
mod registry;
mod relay;
mod shared;
mod stream;

/// The headers that describe one connection and are never forwarded (RFC 9110, section 7.6.1).
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// The pooled client of one protocol and one connect timeout.
type UpstreamClient = Client<TimedConnector<HttpConnector>, ReplayBody>;

/// The response of an endpoint before it is relayed to the caller.
type Answered = axum::http::Response<Incoming>;

/// The idle connections per host that a pooled client of an upstream keeps: as many as hyper
/// allows, so that only the router hop is bounded.
const UNLIMITED_IDLE: usize = usize::MAX;

/// The idle connections per host of the router hop when `GATEWAY_ROUTER_POOL_IDLE` is unset.
pub const DEFAULT_ROUTER_POOL_IDLE: usize = 32;

/// How the gateway talks to its router sidecar (Story 9.2 of issue #27): the protocol of the
/// loopback connections and how many idle ones the pool keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterTransport {
    /// `GATEWAY_ROUTER_PROTOCOL`: `Http1` (keep-alive) or `H2c` (prior knowledge, multiplexed).
    pub protocol: UpstreamProtocol,
    /// `GATEWAY_ROUTER_POOL_IDLE`: the most idle connections per host that the pool keeps.
    pub pool_idle: usize,
}

impl Default for RouterTransport {
    fn default() -> Self {
        Self {
            protocol: UpstreamProtocol::Http1,
            pool_idle: DEFAULT_ROUTER_POOL_IDLE,
        }
    }
}

/// What tells two pooled clients apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ClientKey {
    http2: bool,
    connect_ms: u32,
    idle: usize,
}

/// No connection to the endpoint was established within the connect timeout.
#[derive(Debug, thiserror::Error)]
#[error("the connection to the endpoint timed out")]
struct ConnectTimedOut;

/// The connector of the pooled clients: a connector under the connect timeout.
#[derive(Debug, Clone)]
struct TimedConnector<C> {
    inner: C,
    timeout: Duration,
}

type ConnectError = Box<dyn StdError + Send + Sync>;

impl<C> Service<Uri> for TimedConnector<C>
where
    C: Service<Uri>,
    C::Response: Send + 'static,
    C::Error: Into<ConnectError>,
    C::Future: Send + 'static,
{
    type Response = C::Response;
    type Error = ConnectError;
    type Future = Pin<Box<dyn Future<Output = Result<C::Response, ConnectError>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), ConnectError>> {
        self.inner.poll_ready(context).map_err(Into::into)
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let connecting = self.inner.call(uri);
        let limit = self.timeout;
        Box::pin(async move {
            match tokio::time::timeout(limit, connecting).await {
                Ok(connected) => connected.map_err(Into::into),
                Err(_elapsed) => Err(ConnectTimedOut.into()),
            }
        })
    }
}

/// What tells endpoints apart: their address and port.
trait EndpointId {
    fn id(&self) -> (&str, u16);
}

impl EndpointId for UpstreamEndpoint {
    fn id(&self) -> (&str, u16) {
        (self.address(), self.port())
    }
}

/// `endpoint` as the key its slot is looked up with.
fn id_of(endpoint: &UpstreamEndpoint) -> &dyn EndpointId {
    endpoint
}

/// The owned identity of an endpoint, the key of its [`EndpointSlot`]. A request looks its slot up
/// through its `UpstreamEndpoint` as a `dyn EndpointId`, without building a key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EndpointKey {
    address: Box<str>,
    port: u16,
}

impl EndpointId for EndpointKey {
    fn id(&self) -> (&str, u16) {
        (&self.address, self.port)
    }
}

impl Hash for EndpointKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl Hash for dyn EndpointId + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

impl PartialEq for dyn EndpointId + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for dyn EndpointId + '_ {}

impl<'endpoint> Borrow<dyn EndpointId + 'endpoint> for EndpointKey {
    fn borrow(&self) -> &(dyn EndpointId + 'endpoint) {
        self
    }
}

/// What the forwarder keeps for one endpoint: its key in the health records and the authority of
/// its requests, both built once, and the requests in flight to it.
#[derive(Debug)]
struct EndpointSlot {
    key: Box<str>,
    authority: Option<Authority>,
    in_flight: AtomicU32,
}

impl EndpointSlot {
    fn of(endpoint: &UpstreamEndpoint) -> (EndpointKey, Self) {
        let key = EndpointKey {
            address: Box::from(endpoint.address()),
            port: endpoint.port(),
        };
        let slot = Self {
            key: endpoint_key(endpoint).into_boxed_str(),
            authority: authority_of(endpoint),
            in_flight: AtomicU32::new(0),
        };
        (key, slot)
    }

    /// The authority of the requests to the endpoint; `None` when its address names no host.
    const fn authority(&self) -> Option<&Authority> {
        self.authority.as_ref()
    }

    fn in_flight(&self) -> u32 {
        self.in_flight.load(Ordering::Acquire)
    }
}

/// One request in flight to an endpoint, counted until the guard drops.
#[derive(Debug)]
struct InFlight(Arc<EndpointSlot>);

impl InFlight {
    fn enter(slot: Arc<EndpointSlot>) -> Self {
        slot.in_flight
            .update(Ordering::AcqRel, Ordering::Acquire, |count| {
                count.saturating_add(1)
            });
        Self(slot)
    }

    /// The key of the endpoint in the health records.
    fn key(&self) -> &str {
        &self.0.key
    }

    /// The slot of the endpoint.
    fn slot(&self) -> &EndpointSlot {
        &self.0
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0
            .in_flight
            .update(Ordering::AcqRel, Ordering::Acquire, |count| {
                count.saturating_sub(1)
            });
    }
}

/// Forwards requests over pooled hyper clients to the endpoints that the directory offers.
#[derive(Debug)]
pub struct HyperUpstreamForwarder {
    endpoints: EndpointView,
    zone_aware: bool,
    rng: Arc<dyn Rng>,
    clients: SharedMap<ClientKey, UpstreamClient>,
    slots: SharedMap<EndpointKey, EndpointSlot>,
    registry: Arc<Registry>,
    zones: ZoneTally,
    router: Option<UpstreamEndpoint>,
    transport: RouterTransport,
}

/// The request as every attempt sends it, apart from its endpoint and its body.
#[derive(Debug)]
struct Template {
    method: Method,
    uri: Uri,
    version: Version,
    headers: HeaderMap,
}

/// What the attempts of one request share: where it goes, how it is sent and what it carries.
#[derive(Debug, Clone, Copy)]
struct Shared<'a> {
    target: &'a UpstreamTarget,
    template: &'a Template,
    payload: &'a Payload,
}

/// Why an attempt failed and whether the request provably did not reach the endpoint.
#[derive(Debug, Clone, Copy)]
struct Failure {
    error: ForwardError,
    delivery: Delivery,
}

impl HyperUpstreamForwarder {
    /// A forwarder over the endpoints of `endpoints`; `zone_aware` is `UPSTREAM_ZONE_AWARE` and
    /// `rng` supplies the draws of the endpoint choice.
    #[must_use]
    pub fn new(endpoints: EndpointView, zone_aware: bool, rng: Arc<dyn Rng>) -> Self {
        Self {
            endpoints,
            zone_aware,
            rng,
            clients: SharedMap::new(),
            slots: SharedMap::new(),
            registry: Registry::new(),
            zones: ZoneTally::default(),
            router: None,
            transport: RouterTransport::default(),
        }
    }

    /// The same forwarder that speaks `transport` to the router (Story 9.2 of issue #27); the
    /// default is pooled HTTP/1.1 with [`DEFAULT_ROUTER_POOL_IDLE`] idle connections.
    #[must_use]
    pub const fn with_router_transport(mut self, transport: RouterTransport) -> Self {
        self.transport = transport;
        self
    }

    /// The same forwarder that sends the requests of federated routes to the router at `address`,
    /// `GATEWAY_ROUTER_URL`; without one they have no endpoint (Story 5.4 of issue #27).
    #[must_use]
    pub fn with_router(mut self, address: Option<SocketAddr>) -> Self {
        self.router = address.map(|address| {
            UpstreamEndpoint::new(EndpointParts {
                address: address.ip().to_string(),
                port: address.port(),
                zone: None,
                pod: None,
                conditions: EndpointConditions::healthy(),
            })
        });
        self
    }

    /// Whether the router of `GATEWAY_ROUTER_URL` answers `GET path` with a 2xx status, asked over
    /// a pooled HTTP/1.1 client of its own, separate from the pool of the federated routes; `false` without a router, when the
    /// request cannot be sent or when any other status comes back (Story 5.7 of issue #27).
    pub async fn router_ready(&self, path: &PathAndQuery) -> bool {
        readiness::router_ready(self, path).await
    }

    /// The endpoints offered to the requests of `target`: the router for a federated route that
    /// does not bypass it, the endpoints of the upstream's Service for any other.
    fn offered(&self, target: &UpstreamTarget) -> Vec<UpstreamEndpoint> {
        if target.via_router() {
            return self.router.iter().cloned().collect();
        }
        self.endpoints.offered(target.service())
    }

    /// Forwards the WebSocket upgrade of `request` to an endpoint of the upstream of `target`.
    ///
    /// The endpoint is chosen like the endpoint of any other request. When it answers `101`, the
    /// client is answered `101` with the headers of the endpoint, and a task splices the two
    /// upgraded connections until one ends or the registry closes the stream; the concurrency
    /// permit of the upstream and the in-flight count of the endpoint are held until then. Any
    /// other answer of the endpoint is relayed as it is.
    ///
    /// # Errors
    ///
    /// The [`ForwardError`] that says why no answer came back: the request carries no
    /// registration of its stream, the upstream is overloaded or has no endpoint, or the
    /// endpoint could not be reached in time.
    pub async fn forward_upgrade(
        &self,
        target: UpstreamTarget,
        request: Request,
    ) -> Result<Response, ForwardError> {
        stream::forward_upgrade(self, target, request).await
    }

    async fn deliver(
        &self,
        target: UpstreamTarget,
        request: Request,
    ) -> Result<Response, ForwardError> {
        if declared_above(request.headers(), target.body_limit()) {
            return Err(ForwardError::BodyTooLarge);
        }
        let deadline = deadline_of(&target);
        let stream = request.extensions().get::<Arc<StreamHandle>>().cloned();
        let accepted = request.extensions().get::<Accepted>().copied();
        let (parts, body) = request.into_parts();
        // The body is read under the deadline and before the permit is taken: a client that
        // trickles it neither holds a slot of the upstream nor outlasts the request timeout.
        let buffering = Payload::prepare(body, target.body_limit(), buffers(&target, &parts));
        let payload = within(deadline, buffering)
            .await
            .map_err(payload::unread_in_time)??;
        let permit = self
            .registry
            .admit(&target)
            .map_err(|full| unattempted(&target, full))?;
        let template = Template::of(parts, &target, protocol_of(&target, self.transport));
        let shared = Shared {
            target: &target,
            template: &template,
            payload: &payload,
        };
        let written = Instant::now();
        let attempts = self.attempts(shared);
        let answered = within(deadline, attempts)
            .await
            .map_err(|late| unattempted(&target, late))??;
        let residence = Residence::answered(accepted, written);
        Ok(guarded(
            relayed(answered, deadline, permit, residence),
            stream,
        ))
    }

    /// The first attempt and, when the rules allow it, one retry on another endpoint.
    async fn attempts(&self, shared: Shared<'_>) -> Result<Answered, ForwardError> {
        let first = self
            .choose(shared.target, None)
            .map_err(|none| unattempted(shared.target, none))?;
        let failure = match self.attempt(shared, &first, 1).await {
            Ok(answered) => return Ok(answered),
            Err(failure) => failure,
        };
        let Some(second) = self.alternative(shared, failure, &first) else {
            return Err(failure.error);
        };
        self.attempt(shared, &second, 2)
            .await
            .map_err(|failed| failed.error)
    }

    /// One attempt on `endpoint`: the response headers must arrive within the timeout.
    async fn attempt(
        &self,
        shared: Shared<'_>,
        endpoint: &UpstreamEndpoint,
        number: u32,
    ) -> Result<Answered, Failure> {
        let Shared {
            target,
            template,
            payload,
        } = shared;
        let in_flight = InFlight::enter(self.slot(endpoint));
        let key = in_flight.key();
        let request = template
            .request(in_flight.slot(), payload.body())
            .map_err(|error| Failure::unsent(unattempted(target, error)))?;
        self.registry.count_request(target);
        self.zones
            .attempted(self.endpoints.own_zone().as_ref(), endpoint.zone());
        let wait = Duration::from_millis(u64::from(target.headers_timeout_ms()));
        let sent = Instant::now();
        let attempt = Attempt {
            target,
            number,
            started: sent,
        };
        match tokio::time::timeout(wait, self.client(target).request(request)).await {
            Ok(Ok(answered)) => {
                observe::round_trip(endpoint.zone(), sent.elapsed());
                self.settle(target, key, answered.status().is_server_error());
                Ok(answered)
            }
            Ok(Err(error)) => {
                let verdict = classify(&error);
                log_attempt(attempt, &error, verdict);
                Err(self.failed(target, key, verdict))
            }
            Err(_elapsed) => {
                log_late(attempt);
                Err(Failure {
                    error: ForwardError::ResponseTimeout,
                    delivery: Delivery::MaybeSent,
                })
            }
        }
    }

    /// The endpoint of the retry, when the failed attempt may be retried: the rules allow it, the
    /// body can be sent again, another endpoint is offered and the retry budget has room.
    fn alternative(
        &self,
        shared: Shared<'_>,
        failure: Failure,
        failed: &UpstreamEndpoint,
    ) -> Option<UpstreamEndpoint> {
        let Shared {
            target,
            template,
            payload,
        } = shared;
        let case = RetryCase {
            policy: target.retry(),
            method: HttpMethod::parse(template.method.as_str())?,
            graphql: target.graphql(),
            body: payload.kind(),
            delivery: failure.delivery,
            retries_made: 0,
        };
        if !RetryRule::allows(&case) || !payload.replayable() {
            return None;
        }
        let next = self.choose(target, Some(failed)).ok()?;
        self.registry.try_retry(target).then_some(next)
    }

    /// Records the answer of an endpoint: a 5xx response counts as a failure, any other as a good
    /// answer.
    fn settle(&self, target: &UpstreamTarget, key: &str, server_error: bool) {
        if server_error {
            self.record_error(target, key);
        } else {
            self.registry.record_success(key);
        }
    }

    /// The failure of an attempt on the endpoint `key`; a connect error counts towards the
    /// ejection of the endpoint.
    fn failed(&self, target: &UpstreamTarget, key: &str, classified: Classified) -> Failure {
        if classified.connect {
            self.record_error(target, key);
        }
        Failure {
            error: classified.error,
            delivery: classified.delivery,
        }
    }

    fn record_error(&self, target: &UpstreamTarget, key: &str) {
        let offered: Vec<Arc<EndpointSlot>> = self
            .offered(target)
            .iter()
            .map(|endpoint| self.slot(endpoint))
            .collect();
        let keys: Vec<&str> = offered.iter().map(|slot| &*slot.key).collect();
        let rule = OutlierRule::for_threshold(target.outlier_threshold());
        self.registry.record_error(key, &rule, &keys);
    }

    /// The slot of `endpoint`, made on its first request: its key is formatted once.
    fn slot(&self, endpoint: &UpstreamEndpoint) -> Arc<EndpointSlot> {
        self.slots
            .get_or_insert(id_of(endpoint), || EndpointSlot::of(endpoint))
    }

    /// The requests in flight to `endpoint`; none for an endpoint that never had a request.
    fn in_flight_to(&self, endpoint: &UpstreamEndpoint) -> u32 {
        self.slots
            .get(id_of(endpoint))
            .map_or(0, |slot| slot.in_flight())
    }

    /// Whether `endpoint` is ejected at `now`; an endpoint that never had a request is not.
    fn is_ejected(&self, endpoint: &UpstreamEndpoint, now: u64) -> bool {
        self.slots
            .get(id_of(endpoint))
            .is_some_and(|slot| self.registry.is_ejected(&slot.key, now))
    }

    /// The endpoints that a new request may go to: those that are not ejected (all of them when
    /// every one is) and, on a retry, not the endpoint `avoid` that just failed.
    fn pool(
        &self,
        target: &UpstreamTarget,
        avoid: Option<&UpstreamEndpoint>,
    ) -> Vec<UpstreamEndpoint> {
        let offered = self.offered(target);
        let now = self.registry.now_ms();
        let healthy: Vec<UpstreamEndpoint> = offered
            .iter()
            .filter(|endpoint| !self.is_ejected(endpoint, now))
            .cloned()
            .collect();
        let pool = if healthy.is_empty() { offered } else { healthy };
        pool.into_iter()
            .filter(|endpoint| avoid.is_none_or(|failed| failed.id() != endpoint.id()))
            .collect()
    }

    /// The endpoint of a new request: the selector over the pool of the Service of `target`.
    fn choose(
        &self,
        target: &UpstreamTarget,
        avoid: Option<&UpstreamEndpoint>,
    ) -> Result<UpstreamEndpoint, ForwardError> {
        let pool = self.pool(target, avoid);
        let candidates: Vec<Candidate<'_>> = pool
            .iter()
            .map(|endpoint| Candidate {
                endpoint,
                in_flight: self.in_flight_to(endpoint),
            })
            .collect();
        let selector = EndpointSelector::new(
            self.endpoints.own_zone(),
            self.zone_aware,
            DEFAULT_SPILL_THRESHOLD,
        );
        let chosen = selector.select(&candidates, self.rng.as_ref());
        drop(candidates);
        chosen
            .and_then(|index| pool.into_iter().nth(index))
            .ok_or(ForwardError::NoEndpoint)
    }

    /// The pooled client for the protocol and the connect timeout of `target`, built on first use.
    fn client(&self, target: &UpstreamTarget) -> Arc<UpstreamClient> {
        let idle = if target.via_router() {
            self.transport.pool_idle
        } else {
            UNLIMITED_IDLE
        };
        self.pooled(ClientKey {
            http2: protocol_of(target, self.transport) == UpstreamProtocol::H2c,
            connect_ms: target.connect_timeout_ms(),
            idle,
        })
    }

    /// The pooled client of `key`, built on first use and shared by every later request.
    fn pooled(&self, key: ClientKey) -> Arc<UpstreamClient> {
        self.clients
            .get_or_insert(&key, || (key, build_client(key)))
    }
}

#[async_trait::async_trait]
impl UpstreamForwarder for HyperUpstreamForwarder {
    type Request = Request;
    type Response = Response;

    async fn forward(
        &self,
        target: UpstreamTarget,
        request: Request,
    ) -> Result<Response, ForwardError> {
        if opens_websocket(&request) {
            self.forward_upgrade(target, request).await
        } else {
            self.deliver(target, request).await
        }
    }
}

fn build_client(key: ClientKey) -> UpstreamClient {
    let mut connector = HttpConnector::new();
    connector.set_nodelay(true);
    let timed = TimedConnector {
        inner: connector,
        timeout: Duration::from_millis(u64::from(key.connect_ms)),
    };
    let mut builder = Client::builder(TokioExecutor::new());
    builder
        .pool_timer(TokioTimer::new())
        .pool_max_idle_per_host(key.idle)
        .http2_only(key.http2);
    builder.build(timed)
}

/// The protocol spoken to the endpoints of `target`: the one of `transport` to the router of a
/// federated route, whatever its upstream names, and the upstream's protocol otherwise, also to the
/// subgraph upstream of a request that bypasses the router.
const fn protocol_of(target: &UpstreamTarget, transport: RouterTransport) -> UpstreamProtocol {
    if target.via_router() {
        transport.protocol
    } else {
        target.protocol()
    }
}

/// The key of an endpoint in the in-flight counts.
fn endpoint_key(endpoint: &UpstreamEndpoint) -> String {
    format!("{}:{}", endpoint.address(), endpoint.port())
}

/// Whether the request declares a body above `limit`, so that it is refused before a connection
/// is made.
fn declared_above(headers: &HeaderMap, limit: u64) -> bool {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| length > limit)
}

impl Template {
    /// The request of `parts` as the attempts send it: the protocol version of the upstream and no
    /// hop-by-hop headers; a federated request, also one that bypasses the router, asks for an
    /// uncompressed response.
    fn of(parts: Parts, target: &UpstreamTarget, protocol: UpstreamProtocol) -> Self {
        let mut headers = parts.headers;
        strip_fixed_hop_by_hop(&mut headers);
        if target.federated() {
            ask_for_identity(&mut headers);
        }
        Self {
            method: parts.method,
            uri: parts.uri,
            version: match protocol {
                UpstreamProtocol::Http1 => Version::HTTP_11,
                UpstreamProtocol::H2c => Version::HTTP_2,
            },
            headers,
        }
    }

    /// The request for the endpoint of `slot`: its absolute target, the headers and `body`.
    fn request(
        &self,
        slot: &EndpointSlot,
        body: ReplayBody,
    ) -> Result<axum::http::Request<ReplayBody>, ForwardError> {
        let uri = slot
            .authority()
            .and_then(|authority| absolute(authority, &self.uri))
            .ok_or(ForwardError::NoEndpoint)?;
        let mut request = axum::http::Request::new(body);
        *request.method_mut() = self.method.clone();
        *request.uri_mut() = uri;
        *request.version_mut() = self.version;
        *request.headers_mut() = self.headers.clone();
        Ok(request)
    }
}

impl Failure {
    /// A request that never left the gateway.
    const fn unsent(error: ForwardError) -> Self {
        Self {
            error,
            delivery: Delivery::NotSent,
        }
    }
}

/// Whether the body of the request is read into memory: when the request may be retried after it
/// was sent, which takes a route with the retry policy `idempotent`, an idempotent method and, on
/// GraphQL routes, no chance of a mutation.
fn buffers(target: &UpstreamTarget, parts: &Parts) -> bool {
    HttpMethod::parse(parts.method.as_str()).is_some_and(|method| {
        RetryRule::allows(&RetryCase {
            policy: target.retry(),
            method,
            graphql: target.graphql(),
            body: RequestBody::Empty,
            delivery: Delivery::MaybeSent,
            retries_made: 0,
        })
    })
}

/// The moment the whole request must be over, `None` for a streaming route.
fn deadline_of(target: &UpstreamTarget) -> Option<Instant> {
    let limit = Duration::from_millis(u64::from(target.request_timeout_ms()?));
    Instant::now().checked_add(limit)
}

/// Runs `work` until `deadline`, when there is one; the request fails with
/// [`ForwardError::ResponseTimeout`] when it runs out.
async fn within<F: Future>(deadline: Option<Instant>, work: F) -> Result<F::Output, ForwardError> {
    match deadline {
        Some(at) => tokio::time::timeout_at(at, work)
            .await
            .map_err(|_elapsed| ForwardError::ResponseTimeout),
        None => Ok(work.await),
    }
}

/// The authority of the requests to `endpoint`, with an IPv6 address in brackets; `None` when the
/// address names no host. It is built once, when the slot of the endpoint is made.
fn authority_of(endpoint: &UpstreamEndpoint) -> Option<Authority> {
    let address = endpoint.address();
    let authority = if address.contains(':') {
        format!("[{address}]:{}", endpoint.port())
    } else {
        format!("{address}:{}", endpoint.port())
    };
    Authority::try_from(authority).ok()
}

/// The target of the request on the endpoint of `authority`: the path and query that the pipeline
/// decided on. The parts are reused as they are, so nothing is formatted or parsed again.
fn absolute(authority: &Authority, uri: &Uri) -> Option<Uri> {
    let mut parts = UriParts::default();
    parts.scheme = Some(Scheme::HTTP);
    parts.authority = Some(authority.clone());
    parts.path_and_query = Some(
        uri.path_and_query()
            .cloned()
            .unwrap_or_else(|| PathAndQuery::from_static("/")),
    );
    Uri::from_parts(parts).ok()
}

/// Removes the fixed list of connection headers from a request. The headers that the client's
/// `Connection` names are removed earlier, before the gateway sets its own, so that a token can
/// never delete a header the gateway owns.
fn strip_fixed_hop_by_hop(headers: &mut HeaderMap) {
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

/// Replaces the client's `Accept-Encoding` with `identity`, so that the router (and any other
/// target of a federated route) compresses nothing and the gateway compresses the response once,
/// at the edge (Story 8.8 of issue #27).
fn ask_for_identity(headers: &mut HeaderMap) {
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
}

/// Removes the headers of the connection: the fixed list and every header that `Connection`
/// names. It is used for responses.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<String> = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .collect();
    for name in named.iter().map(String::as_str).chain(HOP_BY_HOP) {
        headers.remove(name);
    }
}

/// The response of the upstream as the caller receives it: the body is relayed as it arrives,
/// under the deadline of the request, and holds the concurrency permit until it ends. When it
/// ends, the residence of the request in the gateway is reported.
fn relayed(
    response: Answered,
    deadline: Option<Instant>,
    permit: Permit,
    residence: Option<Residence>,
) -> Response {
    let (mut parts, body) = response.into_parts();
    strip_hop_by_hop(&mut parts.headers);
    let relay = RelayBody::new(body, deadline, permit, residence);
    Response::from_parts(parts, Body::new(relay))
}

#[cfg(test)]
mod tests;
