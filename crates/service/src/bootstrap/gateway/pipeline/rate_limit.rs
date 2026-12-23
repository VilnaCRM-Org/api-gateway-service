//! The rate-limit step of the pipeline (Story 12.2, FR-63, FR-65).
//!
//! The step follows the route match. The local per-IP flood guard decides first, for every matched
//! route; then the policies of the route that count by the client address or by the route are
//! decided in the shared store, before authentication. The policies that count by the subject are
//! decided after authentication, so a request that authentication refuses never consumes a subject
//! quota. A route without a rate policy never reaches the shared store. A request over a limit is
//! answered 429 `rate_limited` with `Retry-After`.
//!
//! The client address is the peer of the connection, which the accept loop of the public server
//! hands to the pipeline as a [`ClientAddress`] request extension; behind the edge proxy it is the
//! address that the proxy names.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::http::header::RETRY_AFTER;
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use iam_application::{
    Principal, RateLimitGate, RateLimitPorts, RateRequest, RateStage, RateStoreBounds,
};
use iam_domain::{
    BootClock, LocalRateLimiter, PolicySnapshot, RateDecision, RateDecisionRule, ReadyPeers,
    RequestDigester, RouteState, SubjectId, SubjectRef,
};
use iam_infrastructure::{
    BucketLocalRateLimiter, LinuxBootClock, Sha256RequestDigester, ValkeyRateLimitStore,
};
use shared_application::http::Problem;

use super::Refusal;
use crate::config::{GatewayConfig, RateLimitSettings};

/// The `type` of the 429 problem of a request over a rate limit.
pub const TYPE_RATE_LIMITED: &str = "/problems/rate_limited";

/// The most buckets each pool of the local limiter keeps.
const BUCKET_CAPACITY: usize = 100_000;

/// The address of the client of a request: the peer of the connection or, behind the edge proxy,
/// the one its header names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddress {
    ip: IpAddr,
    recorded: bool,
}

impl ClientAddress {
    /// The address of the peer.
    #[must_use]
    pub const fn ip(self) -> IpAddr {
        self.ip
    }

    /// The same address, which the access record of the request carries.
    #[must_use]
    pub const fn recorded(self) -> Self {
        Self {
            recorded: true,
            ..self
        }
    }

    /// The address for the access record; `None` unless the gateway reads client addresses from
    /// the header of the edge proxy.
    #[must_use]
    pub fn for_record(self) -> Option<IpAddr> {
        self.recorded.then_some(self.ip)
    }
}

impl From<IpAddr> for ClientAddress {
    fn from(ip: IpAddr) -> Self {
        Self {
            ip,
            recorded: false,
        }
    }
}

/// The bits of an IPv6 address that name its /64.
const IPV6_PREFIX_64: u128 = !0 << 64;

/// The address that the per-IP guard, the address-scoped limits and the per-IP connection cap count
/// a client by.
///
/// An IPv4-mapped IPv6 address is its IPv4 form, and a native IPv6 address is cut to its /64, so a
/// client that holds a whole /64 cannot rotate addresses to escape a limit. The full address stays
/// in `X-Forwarded-For` and the access log.
#[must_use]
pub const fn rate_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(std::net::Ipv6Addr::from_bits(v6.to_bits() & IPV6_PREFIX_64)),
        v4 @ IpAddr::V4(_) => v4,
    }
}

impl From<SocketAddr> for ClientAddress {
    fn from(peer: SocketAddr) -> Self {
        Self::from(peer.ip())
    }
}

/// The gate of production, over the Valkey at `RATE_LIMIT_STORE_URL`.
///
/// Every call of the shared store is bounded by `RATE_LIMIT_STORE_TIMEOUT`, and the breaker opens
/// for `RATE_LIMIT_BREAKER_OPEN_DURATION` after five consecutive failures; the local limiter holds
/// the flood guard and the fallback buckets, which divide a limit among the `peers` that are
/// ready.
#[must_use]
pub fn gate_from_config(config: &GatewayConfig, peers: Arc<dyn ReadyPeers>) -> Arc<RateLimitGate> {
    let clock: Arc<dyn BootClock> = Arc::new(LinuxBootClock);
    let guard = RateDecisionRule::new(
        config.rate_limit.guard.limit,
        config.rate_limit.guard.period,
        config.rate_limit.guard.burst,
    );
    let local: Arc<dyn LocalRateLimiter> = Arc::new(BucketLocalRateLimiter::new(
        Arc::clone(&clock),
        guard,
        BUCKET_CAPACITY,
    ));
    let digester: Arc<dyn RequestDigester> = Arc::new(Sha256RequestDigester);
    Arc::new(RateLimitGate::new(
        RateLimitPorts {
            store: Arc::new(valkey_store(&config.rate_limit)),
            local,
            digester,
            clock,
            peers,
        },
        RateStoreBounds {
            store_timeout: config.rate_limit.store_timeout,
            breaker_open_duration: config.rate_limit.breaker_open_duration,
        },
    ))
}

/// The local per-IP flood guard alone, for the answers of the gateway itself that match no route,
/// such as the merged document of a docs host (ADR 0033).
pub(super) fn guard(gate: Option<&Arc<RateLimitGate>>, parts: &Parts) -> Result<(), Refusal> {
    gate.map_or(Ok(()), |gate| {
        refuse(gate.check_guard(client_ip(parts).as_deref()))
    })
}

/// The step before authentication: the flood guard, then the policies of the route that count
/// by the client address or the route.
pub(super) async fn before_authentication(
    gate: Option<&Arc<RateLimitGate>>,
    parts: &Parts,
    snapshot: &Arc<dyn PolicySnapshot>,
    route: &RouteState,
) -> Result<(), Refusal> {
    let Some(gate) = gate else {
        return Ok(());
    };
    let ip = client_ip(parts);
    refuse(gate.check_guard(ip.as_deref()))?;
    let request = request_of(snapshot, route, ip.as_deref(), None);
    refuse(gate.check(RateStage::Anonymous, &request).await)
}

/// The step after authentication: the policies of the route that count by the subject.
pub(super) async fn subject(
    gate: Option<&Arc<RateLimitGate>>,
    parts: &Parts,
    snapshot: &Arc<dyn PolicySnapshot>,
    route: &RouteState,
    principal: &Principal,
) -> Result<(), Refusal> {
    let Some(gate) = gate else {
        return Ok(());
    };
    let subject = subject_of(principal.subject());
    let ip = client_ip(parts);
    let request = request_of(snapshot, route, ip.as_deref(), Some(&subject));
    refuse(gate.check(RateStage::Authenticated, &request).await)
}

/// The Valkey store of `RATE_LIMIT_STORE_URL`, trusting `RATE_LIMIT_STORE_CA_FILE` when it is set.
fn valkey_store(settings: &RateLimitSettings) -> ValkeyRateLimitStore {
    let store = ValkeyRateLimitStore::new(settings.store.clone());
    match settings.store_ca.clone() {
        Some(ca) => store.with_ca(ca),
        None => store,
    }
}

fn request_of<'request>(
    snapshot: &'request Arc<dyn PolicySnapshot>,
    route: &'request RouteState,
    ip: Option<&'request str>,
    subject: Option<&'request SubjectRef>,
) -> RateRequest<'request> {
    RateRequest {
        snapshot: snapshot.as_ref(),
        policies: route.fields.rate_policies(),
        route: route.id,
        ip,
        subject,
    }
}

/// The client address of the request, as text, when the accept loop recorded one.
fn client_ip(parts: &Parts) -> Option<String> {
    parts
        .extensions
        .get::<ClientAddress>()
        .map(|client| rate_key(client.ip()).to_string())
}

/// The subject that the token of a principal proved.
fn subject_of(subject: &SubjectId) -> SubjectRef {
    match subject {
        SubjectId::User(id) => SubjectRef::user(*id),
        SubjectId::Service(name) => SubjectRef::service(name.clone()),
    }
}

/// A rejection is the refusal 429 with the seconds to wait; an admitted request goes on.
fn refuse(decision: RateDecision) -> Result<(), Refusal> {
    decision
        .retry_after_seconds()
        .map_or(Ok(()), |seconds| Err(Refusal::RateLimited(seconds)))
}

/// The 429 problem `rate_limited` with `Retry-After: <seconds>`.
pub(super) fn rate_limited(retry_after_seconds: u64) -> Response {
    let problem = Problem {
        r#type: TYPE_RATE_LIMITED,
        ..Problem::new(StatusCode::TOO_MANY_REQUESTS)
            .with_detail("The rate limit of the route is exceeded.")
    };
    let mut response = problem.into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(retry_after_seconds));
    response
}

#[cfg(test)]
mod tests;
