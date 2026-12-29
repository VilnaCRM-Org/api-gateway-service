//! The request pipeline of the public listener (FR-59, architecture section 8.1).
//!
//! Story 10.2 builds it as far as: one snapshot load and the freshness check, the route match on
//! the host, the method and the normalised path, authentication, authorization and the hand-over
//! to the [`UpstreamForwarder`] port.
//!
//! The steps run in the order of FR-59. The steps of later stories have their place in it and do
//! nothing yet: the header and connection limits of Story 10.9 come before the read-your-writes
//! barrier, the CORS slot of Story 10.12 follows the route match, the header rewrite of Story 10.4
//! comes before the forward and the access record of Story 14.1 after the response.
//!
//! The CORS slot of Story 10.12 answers a preflight after the route match and before the rate
//! limits and authentication, and marks the responses to allowed origins; the CSRF rule runs right
//! after authentication.
//!
//! The header rewrite of Story 10.4 runs just before the forward: the client's `X-IAM-*`,
//! `Forwarded` and `X-Forwarded-*` headers are removed, the principal headers are set, and the
//! credentials go only to upstreams with `forwardCredentials = true`. Every response, the answers
//! of the gateway itself included, carries `X-IAM-Policy-Version`.
//!
//! The rate-limit step of Story 12.2 follows the route match: the local per-IP guard, then the
//! policies of the route that count by address or route, before authentication, and those that
//! count by subject after it. Over a limit the answer is 429 `rate_limited` with `Retry-After`.
//!
//! The read-your-writes barrier of Story 10.10 runs before the snapshot load, only for a request
//! that names a policy version with `X-IAM-Min-Policy-Version` or the `__Host-iam_pv` cookie: a
//! version the pod has not seen is 503 `iam_propagating` at once, a version it has seen but not
//! published is waited for up to `RYW_MAX_WAIT`. A response that carries `Iam-Policy-Version` also
//! gets the `__Host-iam_pv` cookie.
//!
//! A route flagged `anonymous` (Story 10.6) skips authentication, the policies that count by
//! subject and authorization: [`RequestAuthorizer::authorize_anonymous`] allows it without a key,
//! the token is never read, and the upstream receives no principal header. The freshness check, the
//! body limit and the rate limits before authentication apply to it as to every route.
//!
//! A route flagged `streaming` (Story 11.1) registers the stream it opens in the stream registry
//! once the decision allowed it, and a subject at its stream cap is refused 429
//! `connection_limit_exceeded` before any upgrade. The forwarder relays the WebSocket upgrade or
//! the event stream under that registration, and the registry closes the stream when the policy
//! no longer allows it.
//!
//! On a docs host of `GATEWAY_DOCS_HOSTS` (ADR 0033), `GET` and `HEAD` of the merged `OpenAPI`
//! document are answered by the gateway itself from the prebuilt document, and those of its viewer
//! at `/api/docs` and `/api/docs/{*file}` from the vendored Swagger UI, after the freshness check and
//! the per-IP guard and before the route lookup; only the public listener has docs hosts.
//!
//! A route flagged `federated` (Story 5.4 of issue #27, ADR 0034) is a GraphQL route whose documents
//! the [`FederatedRequestAuthorizer`] decides against the supergraph of the snapshot, every
//! coordinate with the key of each subgraph that owns it, and whose allowed requests the forwarder
//! sends to the router sidecar of `GATEWAY_ROUTER_URL`. Authentication, the rate limits, the body
//! limit, the parse budget and the freshness check apply as on every GraphQL route, and the flag
//! `anonymous` does not lift authentication on it. It opens no stream, because no open federated
//! operation could be decided again after a revocation: a federated subscription and a route also
//! flagged `streaming` are refused 403 `unknown_operation`, and no subscription socket is opened on
//! it (its upgrade is a `GET`, answered 405). A request of one operation that one subgraph answers
//! alone goes to the upstream that subgraph is bound to instead of the router while
//! `GATEWAY_FEDERATION_BYPASS` is on (Story 8.6 of issue #27, module `bypass`).
//!
//! A request with a token of the platform for test traffic (ADR 0042) is judged first, module
//! `test_traffic`: a wrong token is 403, a shadow token selects the new version of the upstream, and the
//! QA agents may write to a synthetic tenant only.
//!
//! One snapshot answers the whole request: the freshness check, the route, the revocation check and
//! the decision read the same version, and the request drops its `Arc` before it awaits the
//! forwarder (FR-13). The forwarder of production is the `HyperUpstreamForwarder` of Story 10.3:
//! a body above the limit of the route is answered 413, a refused or reset connection 502 and a
//! connect or response timeout 504.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::body::HttpBody as _;
use axum::extract::{Request, State};
use axum::http::header::{CONTENT_LENGTH, HOST, RETRY_AFTER};
use axum::http::request::Parts;
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::from_fn;
use axum::response::{IntoResponse as _, Response};
use iam_application::{
    Authorization, BarrierVerdict, BypassTarget, FederatedPlanCache, FederatedRequestAuthorizer,
    FederatedTypeGraphCache, FreshnessState, GraphQlOperation, Principal, RateLimitGate,
    ReadYourWritesBarrier, RequestAuthorizer, RouteRequest, TracedAuthorization,
};
use iam_domain::{
    Decision, DecisionReason, ForwardError, HttpMethod, IamGatewaySeed, NormalizedPath,
    PathNormalizer, PolicySnapshot, PolicyView, RouteHost, RouteState, ServiceName, TokenIdentity,
    TokenRejection, UpstreamForwarder, UpstreamTarget,
};
use iam_infrastructure::{CachingTokenRepository, SnapshotRevocationView};
use shared_application::http::Problem;
use shared_application::http::fallback::panic_response;
use tower::ServiceBuilder;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tracing::field::display;
use tracing::{Instrument as _, Span};

use self::access::Observed;
use self::headers::Propagated;
use super::compression::EdgeCompression;
use super::docs::DocsCatalog;
use super::docs::viewer::DocsPath;
use super::edge::framing::reject_ambiguous;
use super::graphql_ws::{Handshake, SocketSettings};
use super::listener::stale_response;
use super::streams::{StreamHandle, Streams};
use super::test_traffic::TestTraffic;
use super::upstream::Accepted;
use crate::http::authentication::credential;
use crate::http::method::method_name;
use crate::http::request_id::{REQUEST_ID_HEADER, sanitize_request_id};
use crate::http::trace_context::inbound_trace_id;

mod access;
mod bypass;
mod connection_limit;
mod cors;
mod graphql;
mod headers;
mod rate_limit;
mod read_your_writes;
mod socket;
mod stream;
mod test_traffic;
mod wiring;

pub use access::PipelineAccessLog;
pub use bypass::FEDERATED_REQUESTS_METRIC;
pub use connection_limit::TYPE_CONNECTION_LIMIT;
pub use cors::{TYPE_CORS_REJECTED, TYPE_CSRF_REJECTED};
pub use graphql::decode_operation;
pub use rate_limit::{ClientAddress, TYPE_RATE_LIMITED, gate_from_config, rate_key};
pub use test_traffic::{TYPE_SYNTHETIC_TENANT_REQUIRED, TYPE_TEST_TOKEN_REJECTED};
pub use wiring::{PipelineSetupError, UnauditedCommands, UnreachableUpstreams, from_config};

/// The `type` of the 400 problem of a path that breaks the path rule (FR-7).
pub const TYPE_MALFORMED_PATH: &str = "/problems/malformed_path";

/// The `type` of the 503 problem of a request that names a policy version the pod has not
/// published (FR-14).
pub const TYPE_IAM_PROPAGATING: &str = "/problems/iam_propagating";

/// The `type` of the 403 problem of a caller that lacks the key of the operation.
pub const TYPE_PERMISSION_MISSING: &str = "/problems/permission_missing";

/// The `type` of the 403 problem of an operation that the service of the route does not have.
pub const TYPE_UNKNOWN_OPERATION: &str = "/problems/unknown_operation";

/// The `type` of the 403 problem of a route whose service has no catalogue.
pub const TYPE_UNKNOWN_SERVICE: &str = "/problems/unknown_service";

/// The `type` of the 503 problem of a request on an always-audit or sensitive key whose audit
/// record the audit lane cannot take (audit-or-deny, Story 14.2).
pub const TYPE_AUDIT_UNAVAILABLE: &str = "/problems/audit_unavailable";

/// The `type` of the 503 problem of an upstream at its concurrency limit.
pub const TYPE_UPSTREAM_OVERLOADED: &str = "/problems/upstream_overloaded";

/// The forwarder the pipeline hands an authorized request to, over the types of the HTTP stack.
pub type Forwarder = dyn UpstreamForwarder<Request = Request, Response = Response>;

/// The pipeline: what a request is decided on and the port it is handed to.
#[derive(Debug, Clone)]
pub struct Pipeline {
    view: Arc<dyn PolicyView>,
    freshness: Arc<FreshnessState>,
    tokens: Arc<CachingTokenRepository>,
    authorizer: Arc<RequestAuthorizer>,
    federated: Arc<FederatedRequestAuthorizer>,
    forwarder: Arc<Forwarder>,
    barrier: Option<Arc<ReadYourWritesBarrier>>,
    rate_limits: Option<Arc<RateLimitGate>>,
    access_log: Option<Arc<PipelineAccessLog>>,
    streams: Option<Arc<Streams>>,
    sockets: SocketSettings,
    docs: Option<Arc<DocsCatalog>>,
    compression: EdgeCompression,
    federation_bypass: bool,
    fallbacks: Arc<bypass::Fallbacks>,
    test_traffic: Arc<TestTraffic>,
}

/// What the admission of a request leads to: a forward to the upstream, or an answer of the
/// gateway itself, such as the merged document of a docs host.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "the forward is the hot path and moves by value as the bare `Admitted` did; boxing it \
              would allocate on every forwarded request for the rare answer of the gateway"
)]
enum Admission {
    Forward(Admitted),
    Answered(Response),
}

/// Why the pipeline answers a request itself, kept small until the answer is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// 503 `iam_stale`: no snapshot, or one that is not proven fresh.
    Stale,
    /// 503 `iam_propagating`: the request names a policy version that is not published yet.
    Propagating,
    /// 503 `audit_unavailable`: the request needs an audit record that the audit lane cannot take.
    AuditUnavailable,
    /// 400: the path breaks the path rule.
    MalformedPath,
    /// 400: the body is not a GraphQL request the gateway accepts (Story 10.8).
    BadRequest(&'static str),
    /// 400 `persisted_query_not_found`: no trusted document is registered under the hash of a
    /// persisted query (Story 7.5 of issue #27).
    PersistedQueryNotFound,
    /// 403 `trusted_document_required`: a route flagged `trustedDocumentsOnly` was sent an inline
    /// document (Story 7.5 of issue #27).
    TrustedDocumentRequired,
    /// 405 with `Allow: POST`: a GraphQL route was asked with another method.
    MethodNotAllowed,
    /// 415: the body of a GraphQL request is not `application/json`.
    UnsupportedMediaType,
    /// 413: the body is above the limit of the route.
    PayloadTooLarge,
    /// 404: no route matches.
    NoRoute,
    /// 204: an allowed preflight, answered by the gateway (Story 10.12).
    Preflight,
    /// 403 `cors_rejected`: the preflight is not allowed by the route's CORS policy.
    CorsRejected,
    /// 403 `csrf_rejected`: a cross-site request that rides on the cookie.
    CsrfRejected,
    /// 403 `test_token_rejected`: a token for test traffic that is not accepted.
    TestToken,
    /// 403 `synthetic_tenant_required`: a write of the QA agents outside a synthetic tenant.
    SyntheticTenant,
    /// 429: a rate limit of the route is exceeded; the seconds to wait.
    RateLimited(u64),
    /// 429: the subject holds the most connections it may (Story 10.9).
    ConnectionLimit,
    /// 401: the token is missing or refused.
    Unauthorized,
    /// 403: the caller may not do it.
    Forbidden(DecisionReason),
    /// The forwarder returned no response.
    Failed(ForwardError),
}

impl From<Refusal> for Response {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Stale => stale(),
            Refusal::Propagating => propagating(),
            Refusal::AuditUnavailable => audit_unavailable(),
            Refusal::MalformedPath => malformed_path(),
            Refusal::BadRequest(detail) => graphql::bad_request(detail),
            Refusal::PersistedQueryNotFound => graphql::persisted_query_not_found(),
            Refusal::TrustedDocumentRequired => graphql::trusted_document_required(),
            Refusal::MethodNotAllowed => graphql::method_not_allowed(),
            Refusal::UnsupportedMediaType => graphql::unsupported_media_type(),
            Refusal::PayloadTooLarge => graphql::payload_too_large(),
            Refusal::NoRoute => no_route(),
            Refusal::Preflight => cors::preflight_answer(),
            Refusal::CorsRejected => cors::cors_rejected(),
            Refusal::CsrfRejected => cors::csrf_rejected(),
            Refusal::TestToken => test_traffic::token_rejected(),
            Refusal::SyntheticTenant => test_traffic::tenant_required(),
            Refusal::RateLimited(seconds) => rate_limit::rate_limited(seconds),
            Refusal::ConnectionLimit => connection_limit::refused(),
            Refusal::Unauthorized => unauthorized(),
            Refusal::Forbidden(reason) => forbidden(reason),
            Refusal::Failed(error) => failure(error),
        }
    }
}

impl Refusal {
    /// The reason code that the access record names for the refusal. A refused token has its own
    /// reason, which the pipeline noted when it resolved the token.
    const fn reason(self, token_refusal: Option<DecisionReason>) -> DecisionReason {
        match (self, token_refusal) {
            (Self::Stale | Self::Propagating | Self::AuditUnavailable, _) => {
                DecisionReason::Unavailable
            }
            (
                Self::MalformedPath
                | Self::BadRequest(_)
                | Self::MethodNotAllowed
                | Self::UnsupportedMediaType,
                _,
            ) => DecisionReason::MalformedOperation,
            (Self::NoRoute | Self::PersistedQueryNotFound | Self::TrustedDocumentRequired, _) => {
                DecisionReason::UnknownOperation
            }
            (
                Self::CorsRejected | Self::CsrfRejected | Self::TestToken | Self::SyntheticTenant,
                _,
            ) => DecisionReason::PermissionMissing,
            (Self::PayloadTooLarge | Self::RateLimited(_) | Self::ConnectionLimit, _) => {
                DecisionReason::LimitsExceeded
            }
            (Self::Unauthorized, Some(reason)) | (Self::Forbidden(reason), _) => reason,
            (Self::Unauthorized, None) => DecisionReason::TokenInvalid,
            (Self::Preflight | Self::Failed(_), _) => DecisionReason::Allowed,
        }
    }
}

/// The decision and its reason that the access record names: a request that was admitted is an
/// allow, and so is one whose forwarder failed, which the status of the answer tells apart.
///
/// A request that a route in audit mode forwarded although the decision denied it is a deny with
/// the reason `audit_mode_would_deny` (FR-69).
fn verdict_of(refusal: Option<&Refusal>, seen: &Observed) -> (Decision, DecisionReason) {
    let admitted = if seen.would_deny() {
        DecisionReason::AuditModeWouldDeny
    } else {
        DecisionReason::Allowed
    };
    let reason = refusal.map_or(admitted, |refusal| refusal.reason(seen.token_refusal()));
    (reason.decision(), reason)
}

/// Opens the span `gateway.request` with the method, the request id and the trace id of the caller;
/// the route id, the decision and the status are recorded once known. No other header, no query and
/// no credential is recorded.
fn request_span(request: &Request) -> Span {
    tracing::info_span!(
        "gateway.request",
        http.request.method = method_name(request.method()),
        request_id = request_id_of(request.headers()).unwrap_or_default(),
        trace_id = inbound_trace_id(request.headers()),
        route_id = tracing::field::Empty,
        decision = tracing::field::Empty,
        decision_reason = tracing::field::Empty,
        http.response.status_code = tracing::field::Empty,
    )
}

/// Records the decision of the request and its reason on the current span.
fn record_verdict((decision, reason): (Decision, DecisionReason)) {
    let span = Span::current();
    span.record("decision", decision.as_str());
    span.record("decision_reason", reason.as_str());
}

/// What a request that passed every check needs to be forwarded.
#[derive(Debug)]
struct Admitted {
    target: UpstreamTarget,
    uri: Uri,
    /// The caller the token proved; `None` on a route flagged `anonymous`, which resolves no token.
    principal: Option<Principal>,
    version: i64,
    /// The body to forward: the one the client sent, buffered on a GraphQL route.
    body: Body,
    /// The registration of the stream the request opens, on a route flagged `streaming`.
    stream: Option<Arc<StreamHandle>>,
    /// The handshake of a GraphQL subscription socket (Story 11.3), which the gateway answers
    /// itself instead of forwarding the request.
    socket: Option<Handshake>,
    /// The subgraph a federated request bypasses the router for (Story 8.6 of issue #27), whose
    /// answer is masked as the router would mask it.
    subgraph: Option<ServiceName>,
}

/// What the identification of a request leaves: the caller, the body to forward, on a GraphQL
/// route flagged `streaming` the one operation the request opens its stream with (Story 11.4),
/// and on a federated route the subgraph upstream that answers it instead of the router
/// (Story 8.6 of issue #27).
#[derive(Debug)]
struct Identified {
    principal: Option<Principal>,
    body: Body,
    operation: Option<Arc<GraphQlOperation>>,
    bypass: Option<BypassTarget>,
}

/// What a request matched: its parts, its route and the request the decision reads.
#[derive(Debug, Clone, Copy)]
struct Matched<'request> {
    parts: &'request Parts,
    route: &'request RouteState,
    request: &'request RouteRequest<'request>,
}

impl Pipeline {
    /// A pipeline over the published snapshot of `view`, served while `freshness` finds the pod
    /// fresh. Tokens are resolved through `tokens`, requests are decided by `authorizer` (those of
    /// federated routes against the supergraph, through the same decision path) and the
    /// authorized ones go to `forwarder`.
    #[must_use]
    pub fn new(
        view: Arc<dyn PolicyView>,
        freshness: Arc<FreshnessState>,
        tokens: Arc<CachingTokenRepository>,
        authorizer: Arc<RequestAuthorizer>,
        forwarder: Arc<Forwarder>,
    ) -> Self {
        let federated = Arc::new(FederatedRequestAuthorizer::new(
            Arc::clone(&authorizer),
            Arc::new(FederatedTypeGraphCache::new()),
        ));
        Self {
            view,
            freshness,
            tokens,
            authorizer,
            federated,
            forwarder,
            barrier: None,
            rate_limits: None,
            access_log: None,
            streams: None,
            sockets: SocketSettings::DEFAULT,
            docs: None,
            compression: EdgeCompression::DEFAULT,
            federation_bypass: true,
            fallbacks: Arc::default(),
            test_traffic: Arc::default(),
        }
    }

    /// The same pipeline that accepts the test tokens of `test_traffic`; without it none is accepted.
    #[must_use]
    pub fn with_test_traffic(mut self, test_traffic: Arc<TestTraffic>) -> Self {
        self.test_traffic = test_traffic;
        self
    }

    /// The same pipeline that sends an operation of a federated route that one subgraph answers
    /// alone to the upstream that subgraph is bound to when `enabled`, and every operation to the
    /// router otherwise (`GATEWAY_FEDERATION_BYPASS`, Story 8.6 of issue #27); enabled without it.
    #[must_use]
    pub const fn with_federation_bypass(mut self, enabled: bool) -> Self {
        self.federation_bypass = enabled;
        self
    }

    /// The same pipeline compressing the federated responses of at least `min_bytes`
    /// (`GATEWAY_COMPRESSION_MIN_BYTES`, Story 8.8 of issue #27); 1,024 bytes without it.
    #[must_use]
    pub const fn with_compression(mut self, min_bytes: u64) -> Self {
        self.compression = EdgeCompression::new(min_bytes);
        self
    }

    /// The same pipeline keeping the authorization plans of the operations of federated routes in
    /// `plans`, so that an operation is analysed and planned once per supergraph hash (Story 8.1
    /// of issue #27).
    #[must_use]
    pub fn with_federated_plans(mut self, plans: Arc<dyn FederatedPlanCache>) -> Self {
        self.federated = Arc::new(
            FederatedRequestAuthorizer::new(
                Arc::clone(&self.authorizer),
                Arc::new(FederatedTypeGraphCache::new()),
            )
            .with_plans(plans),
        );
        self
    }

    /// The authorizer of the federated routes, with the plan cache it keeps: the precompute of the
    /// plans of trusted documents fills that cache (Story 8.2 of issue #27).
    #[must_use]
    pub fn federated_authorizer(&self) -> Arc<FederatedRequestAuthorizer> {
        Arc::clone(&self.federated)
    }

    /// The same pipeline that answers `GET` and `HEAD` of the merged `OpenAPI` document on the
    /// docs hosts of `docs` itself, after the freshness check and the per-IP guard and before the
    /// route lookup (ADR 0033). Only the public listener has one.
    #[must_use]
    pub fn with_docs(mut self, docs: Arc<DocsCatalog>) -> Self {
        self.docs = Some(docs);
        self
    }

    /// The same pipeline behind the read-your-writes barrier of FR-14: a request that names a
    /// policy version is held back, or refused, until a snapshot of that version is published.
    #[must_use]
    pub fn with_read_your_writes(mut self, barrier: Arc<ReadYourWritesBarrier>) -> Self {
        self.barrier = Some(barrier);
        self
    }

    /// The same pipeline with the rate-limit step of `gate`; without one no request is limited.
    #[must_use]
    pub fn with_rate_limits(mut self, gate: Arc<RateLimitGate>) -> Self {
        self.rate_limits = Some(gate);
        self
    }

    /// The same pipeline with the access record of Story 14.1 after the response: one record per
    /// request, never waiting and never changing the answer.
    #[must_use]
    pub fn with_access_log(mut self, access_log: Arc<PipelineAccessLog>) -> Self {
        if let Some(gate) = access_log.audit_gate() {
            self.authorizer.install_audit_gate(gate);
        }
        self.access_log = Some(access_log);
        self
    }

    /// The same pipeline with the streams of Story 11.1: a route flagged `streaming` registers the
    /// stream it opens, and the registry decides it again with the rule of this pipeline.
    #[must_use]
    pub fn with_streams(mut self, streams: Arc<Streams>) -> Self {
        streams.install(Arc::new(stream::PipelineRedecision::new(
            Arc::clone(&self.view),
            Arc::clone(&self.authorizer),
            streams.clock(),
        )));
        self.streams = Some(streams);
        self
    }

    /// The same pipeline with the limits of the GraphQL subscription sockets of Story 11.3.
    #[must_use]
    pub const fn with_graphql_ws(mut self, sockets: SocketSettings) -> Self {
        self.sockets = sockets;
        self
    }

    /// Handles one request inside the span `gateway.request`, so that every log line of the
    /// request carries its request id (NFR-27).
    async fn handle(&self, request: Request) -> Response {
        let span = request_span(&request);
        self.handle_traced(request).instrument(span).await
    }

    async fn handle_traced(&self, request: Request) -> Response {
        let (mut parts, body) = request.into_parts();
        parts.extensions.insert(Accepted::now());
        let mark = self.test_traffic.mark(&parts.headers);
        parts.extensions.insert(mark);
        let started = self
            .access_log
            .is_some()
            .then(|| PipelineAccessLog::begin(&parts));
        let mut seen = Observed::default();
        let mut cors = None;
        let admitted = self.admit(&parts, body, &mut seen, &mut cors).await;
        let verdict = verdict_of(admitted.as_ref().err(), &seen);
        record_verdict(verdict);
        let from_iam = admitted.as_ref().is_ok_and(|admission| {
            matches!(admission, Admission::Forward(admitted)
                if admitted.target.upstream().as_str() == IamGatewaySeed::UPSTREAM_NAME)
        });
        let mut response = match admitted {
            Ok(Admission::Forward(admitted)) => self.hand_over(parts, admitted).await,
            Ok(Admission::Answered(response)) => response,
            Err(refusal) => refusal.into(),
        };
        cors::decorate(&mut response, cors.as_ref());
        read_your_writes::carry_version(&mut response, from_iam);
        headers::stamp_version(&mut response, self.response_version(&seen));
        test_traffic::seal(&mut response, mark);
        Span::current().record("http.response.status_code", response.status().as_u16());
        if let (Some(log), Some(started)) = (self.access_log.as_ref(), started) {
            log.finish(started, seen, verdict, &response);
        }
        response
    }

    /// Hands an admitted request on: the upgrade of a GraphQL socket is answered by the gateway
    /// itself, any other request has its headers rewritten and goes to the forwarder.
    async fn hand_over(&self, mut parts: Parts, admitted: Admitted) -> Response {
        if let Some(handshake) = admitted.socket {
            return socket::open(self, parts, &handshake);
        }
        parts.uri = admitted.uri;
        let bypasses = admitted.target.bypasses_router();
        let forward_credentials = admitted.target.forward_credentials();
        match admitted.principal.as_ref() {
            Some(principal) => headers::rewrite(
                &mut parts,
                &Propagated {
                    principal,
                    version: admitted.version,
                    forward_credentials,
                },
            ),
            None => headers::rewrite_anonymous(&mut parts, forward_credentials),
        }
        if bypasses {
            bypass::headers::restrict_request(&mut parts.headers);
        }
        frame(&mut parts.headers, &admitted.body, bypasses);
        stream::admit(self.streams.as_ref(), admitted.stream.as_ref()).await;
        stream::attach(&mut parts, admitted.stream);
        self.forward(
            admitted.target,
            Request::from_parts(parts, admitted.body),
            admitted.subgraph,
        )
        .await
    }

    /// Step 2 of the pipeline: a request that names a policy version waits for it before the
    /// snapshot is loaded. Without a version nothing is read but the headers.
    async fn await_version(&self, headers: &HeaderMap) -> Result<(), Refusal> {
        let Some(barrier) = self.barrier.as_ref() else {
            return Ok(());
        };
        let Some(minimum) = read_your_writes::requested_version(headers) else {
            return Ok(());
        };
        match barrier.admit(minimum).await {
            BarrierVerdict::Proceed => Ok(()),
            BarrierVerdict::Propagating => Err(Refusal::Propagating),
        }
    }

    /// Steps 3 to 8 of the pipeline: the snapshot is loaded here and dropped when this returns, so
    /// nothing of it is held while the forwarder runs.
    async fn admit(
        &self,
        parts: &Parts,
        body: Body,
        seen: &mut Observed,
        cors: &mut Option<cors::Applied>,
    ) -> Result<Admission, Refusal> {
        test_traffic::token(self.rate_limits.as_ref(), parts)?;
        self.await_version(&parts.headers).await?;
        let snapshot = self.snapshot(seen).ok_or(Refusal::Stale)?;
        seen.snapshot(&snapshot);
        let method = HttpMethod::parse(parts.method.as_str()).ok_or(Refusal::NoRoute)?;
        let path =
            PathNormalizer::normalize(parts.uri.path()).map_err(|_rule| Refusal::MalformedPath)?;
        if let Some(answer) = self.docs(parts, &path, &snapshot) {
            return answer.map(Admission::Answered);
        }
        cors::preflight(&snapshot, parts, &path, seen, cors)?;
        let socket = socket::opens(self, &snapshot, parts, method, &path);
        if !socket {
            graphql_posts_only(&snapshot, parts, method, &path, seen)?;
        }
        let route = route_of(&snapshot, parts, method, &path).ok_or(Refusal::NoRoute)?;
        seen.route(&snapshot, route);
        Span::current().record("route_id", display(route.id.as_uuid()));
        cors::simple(parts, route, cors);
        connection_limit::address(parts)?;
        rate_limit::before_authentication(self.rate_limits.as_ref(), parts, &snapshot, route)
            .await?;
        if socket {
            test_traffic::socket(parts)?;
            return socket::admit(&snapshot, parts, route, &path).map(Admission::Forward);
        }
        let request = RouteRequest {
            snapshot: &snapshot,
            service: route.fields.service(),
            enforcement: route.fields.enforcement(),
            method,
            path: &path,
            request_id: request_id_of(&parts.headers),
        };
        let matched = Matched {
            parts,
            route,
            request: &request,
        };
        let identified = self.principal_and_body(&matched, body, seen).await?;
        test_traffic::write(self, &matched, identified.principal.as_ref())?;
        self.assemble(&matched, &path, identified, seen)
            .map(Admission::Forward)
    }

    /// Step 3a of the pipeline: on a docs host the merged document and its viewer, every path
    /// below `/api/docs`, are answered by the gateway once the per-IP guard admits the request;
    /// `None` for every other request.
    fn docs(
        &self,
        parts: &Parts,
        path: &NormalizedPath,
        snapshot: &Arc<dyn PolicySnapshot>,
    ) -> Option<Result<Response, Refusal>> {
        let docs = self.docs.as_ref()?;
        let target = DocsPath::of(path)?;
        let host = host_of(parts).filter(|host| docs.serves(host))?;
        Some(
            connection_limit::address(parts)
                .and_then(|()| rate_limit::guard(self.rate_limits.as_ref(), parts))
                .map(|()| docs.respond(snapshot.as_ref(), &host, &target, parts)),
        )
    }

    /// What the forwarder needs: the target of the route, the URI that was authorized and, on a
    /// route flagged `streaming`, the registration of the stream (Story 11.1).
    fn assemble(
        &self,
        matched: &Matched<'_>,
        path: &NormalizedPath,
        identified: Identified,
        seen: &mut Observed,
    ) -> Result<Admitted, Refusal> {
        let Identified {
            principal,
            body,
            operation,
            bypass,
        } = identified;
        let Matched {
            parts,
            route,
            request,
        } = *matched;
        let snapshot = request.snapshot;
        let (target, uri, subgraph) = destination(matched, path, bypass, &self.fallbacks)?;
        let target = test_traffic::destination(parts, target)?;
        if let Some(subgraph) = subgraph.as_ref() {
            seen.bypassed(target.upstream(), subgraph);
        }
        let stream = stream::register(
            self.streams.as_ref(),
            &stream::Opening {
                parts,
                route,
                snapshot,
                principal: principal.as_ref(),
                key: seen.required_key(),
                operation,
            },
        )?;
        Ok(Admitted {
            target,
            uri,
            principal,
            version: snapshot.version().value(),
            body,
            stream,
            socket: None,
            subgraph,
        })
    }

    /// The principal of the request and the body to forward: a GraphQL route that needs a token
    /// buffers and authorizes its body, every other route leaves it untouched. A federated route
    /// always needs a token, whatever its flag `anonymous` says.
    async fn principal_and_body(
        &self,
        matched: &Matched<'_>,
        body: Body,
        seen: &mut Observed,
    ) -> Result<Identified, Refusal> {
        let flags = matched.route.fields.flags();
        if flags.graphql() && (flags.federated() || !flags.anonymous()) {
            return graphql::identify(self, matched, body, seen).await;
        }
        let principal = self
            .identify(matched.parts, matched.route, matched.request, seen)
            .await?;
        Ok(Identified {
            principal,
            body,
            operation: None,
            bypass: None,
        })
    }

    /// Steps 5 to 7 of the pipeline for a matched route: authentication, the policies that count by
    /// subject and authorization. A route flagged `anonymous` skips all three (FR-63): the token,
    /// valid or not, is never read, and the request has no principal. The freshness check before
    /// the route match, the body limit of the forwarder and the rate limits before authentication
    /// apply to it as to every other route.
    async fn identify(
        &self,
        parts: &Parts,
        route: &RouteState,
        request: &RouteRequest<'_>,
        seen: &mut Observed,
    ) -> Result<Option<Principal>, Refusal> {
        if route.fields.flags().anonymous() {
            let TracedAuthorization {
                authorization,
                trace,
                denied,
                audit_slot,
            } = RequestAuthorizer::authorize_anonymous(request);
            seen.decision(trace, denied);
            seen.hold_audit_slot(audit_slot);
            permitted(authorization)?;
            if forwards_credentials(request.snapshot, route) {
                cors::csrf(parts, request.method, route)?;
            }
            return Ok(None);
        }
        let principal = self.authenticate(request.snapshot, parts, seen).await?;
        cors::csrf(parts, request.method, route)?;
        rate_limit::subject(
            self.rate_limits.as_ref(),
            parts,
            request.snapshot,
            route,
            &principal,
        )
        .await?;
        self.authorize(request, &principal, seen).await?;
        Ok(Some(principal))
    }

    /// The version that every response names: the one of the snapshot the request was decided on,
    /// or the published one when the request ended before a snapshot was loaded.
    fn response_version(&self, seen: &Observed) -> Option<i64> {
        seen.answer_version(|| {
            self.view
                .current()
                .map(|snapshot| snapshot.version().value())
        })
    }

    /// The snapshot of this request: the published one, while the pod is proven fresh. The view is
    /// asked exactly once, whatever the answer of the freshness check.
    fn snapshot(&self, seen: &mut Observed) -> Option<Arc<dyn PolicySnapshot>> {
        let current = self.view.current();
        seen.published(current.as_ref().map(|snapshot| snapshot.version().value()));
        let snapshot = current?;
        self.freshness.is_fresh().then_some(snapshot)
    }

    async fn authenticate(
        &self,
        snapshot: &Arc<dyn PolicySnapshot>,
        parts: &Parts,
        seen: &mut Observed,
    ) -> Result<Principal, Refusal> {
        let revocations = SnapshotRevocationView::over(Arc::clone(snapshot));
        let resolved = self
            .tokens
            .resolve_with(&revocations, &credential(&parts.headers))
            .await;
        seen.token(&resolved);
        let principal = principal_of(resolved)?;
        connection_limit::claim(parts, &principal)?;
        Ok(principal)
    }

    async fn authorize(
        &self,
        request: &RouteRequest<'_>,
        principal: &Principal,
        seen: &mut Observed,
    ) -> Result<(), Refusal> {
        let traced = self.authorizer.authorize_traced(request, principal).await;
        let TracedAuthorization {
            authorization,
            trace,
            denied,
            audit_slot,
        } = traced;
        seen.decision(trace, denied);
        seen.audit_mode(matches!(authorization, Authorization::WouldDeny(_)));
        seen.hold_audit_slot(audit_slot);
        permitted(authorization)
    }

    /// Hands the request to the forwarder; a federated response is compressed at the edge, after
    /// the answer of the subgraph a request bypassed the router for lost every header but those
    /// of its body and had its error messages masked.
    async fn forward(
        &self,
        target: UpstreamTarget,
        request: Request,
        subgraph: Option<ServiceName>,
    ) -> Response {
        let coding = EdgeCompression::coding(target.federated(), request.headers());
        let masking = subgraph.map(bypass::Masking::new);
        bypass::count(&target);
        let via_router = target.via_router();
        let forwarded = self.forwarder.forward(target, request).await;
        let response = answer(bypass::answered(masking, forwarded).await, via_router);
        self.compression.apply(coding, response).await
    }
}

/// A request that uses another method than `POST` on the path of a GraphQL route is refused 405,
/// whatever other route the method and the path would match: an operation never travels in a URL.
fn graphql_posts_only(
    snapshot: &Arc<dyn PolicySnapshot>,
    parts: &Parts,
    method: HttpMethod,
    path: &NormalizedPath,
    seen: &mut Observed,
) -> Result<(), Refusal> {
    graphql::post_route(snapshot, parts, method, path).map_or(Ok(()), |route| {
        seen.route(snapshot, route);
        Err(Refusal::MethodNotAllowed)
    })
}

/// The principal of a resolved token: a token that cannot be checked is a stale pod, any other
/// rejection is a 401.
fn principal_of(resolved: Result<TokenIdentity, TokenRejection>) -> Result<Principal, Refusal> {
    match resolved {
        Ok(identity) => Ok(Principal::from(identity)),
        Err(TokenRejection::Unavailable) => Err(Refusal::Stale),
        Err(_refused) => Err(Refusal::Unauthorized),
    }
}

/// Where an admitted request goes and the target it is sent to: the upstream that the decision
/// lets a federated request bypass the router for, at the path of its binding, with the subgraph
/// it is sent for, or else the upstream of the route at the authorized path.
fn destination(
    matched: &Matched<'_>,
    path: &NormalizedPath,
    bypass: Option<BypassTarget>,
    fallbacks: &bypass::Fallbacks,
) -> Result<(UpstreamTarget, Uri, Option<ServiceName>), Refusal> {
    let Matched {
        parts,
        route,
        request,
    } = *matched;
    let snapshot = request.snapshot;
    let upstream = snapshot
        .upstream_by_id(route.fields.upstream_id())
        .ok_or(Refusal::Failed(ForwardError::NoEndpoint))?;
    let routed = bypass::Routed {
        snapshot: snapshot.as_ref(),
        route,
        router: upstream,
    };
    if let Some(bypassed) = bypass::bypassed(&routed, bypass, fallbacks) {
        return Ok((bypassed.target, bypassed.uri, Some(bypassed.subgraph)));
    }
    let uri = forwarded_uri(path, upstream_query(route.fields.flags().graphql(), parts))
        .ok_or(Refusal::MalformedPath)?;
    Ok((target_of(upstream, route), uri, None))
}

/// Sets `Content-Length` to the length of the body that is forwarded, when that length is known
/// and the client announced one or the request bypasses the router. A GraphQL body is buffered
/// and may be rewritten (a persisted query is forwarded as its document), so the length the client
/// announced would make the upstream wait for bytes that never come, or read too few. Any other
/// request keeps its headers.
fn frame(headers: &mut HeaderMap, body: &Body, bypasses: bool) {
    let announced = bypasses || headers.contains_key(CONTENT_LENGTH);
    if let Some(length) = body.size_hint().exact().filter(|_length| announced) {
        headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    }
}

/// What the decision of the authorizer means for the request.
const fn permitted(authorization: Authorization) -> Result<(), Refusal> {
    match authorization {
        Authorization::Allowed(_version) => Ok(()),
        Authorization::Denied(reason) => Err(Refusal::Forbidden(reason)),
        Authorization::WouldDeny(_reason) => Ok(()),
        Authorization::Unavailable => Err(Refusal::Stale),
        Authorization::AuditUnavailable => Err(Refusal::AuditUnavailable),
    }
}

/// The answer of the gateway: the response of the upstream, or the failure of the forwarder.
///
/// `via_router` is whether the request went to the local router: a router that does not answer in
/// time is unavailable (503), not a slow upstream (504) (NFR-19).
fn answer(forwarded: Result<Response, ForwardError>, via_router: bool) -> Response {
    forwarded.unwrap_or_else(|error| {
        let timed_out = matches!(
            error,
            ForwardError::ConnectTimeout | ForwardError::ResponseTimeout
        );
        if via_router && timed_out {
            router_unavailable()
        } else {
            failure(error)
        }
    })
}

/// The answer when the router accepts no connection or sends no answer within the timeout of the
/// route: 503 with a retry hint, like any other unavailable dependency.
fn router_unavailable() -> Response {
    let mut response = Problem::new(StatusCode::SERVICE_UNAVAILABLE)
        .with_detail("The router did not answer in time.")
        .into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// The router of the public listener: every request goes through the [`Pipeline`].
///
/// The pipeline sits inside the request-id layers and the guard that answers a panic of a request
/// task with 500. A request whose length or path is ambiguous is answered 400 first (Story 10.9).
pub fn router(pipeline: Pipeline) -> Router {
    Router::new().fallback(serve).with_state(pipeline).layer(
        ServiceBuilder::new()
            .layer(from_fn(reject_ambiguous))
            .layer(from_fn(sanitize_request_id))
            .layer(SetRequestIdLayer::new(REQUEST_ID_HEADER, MakeRequestUuid))
            .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER))
            .layer(CatchPanicLayer::custom(panic_response)),
    )
}

async fn serve(State(pipeline): State<Pipeline>, request: Request) -> Response {
    pipeline.handle(request).await
}

/// The route of the request: the host without its port, the method and the canonical path.
fn route_of<'snapshot>(
    snapshot: &'snapshot Arc<dyn PolicySnapshot>,
    parts: &Parts,
    method: HttpMethod,
    path: &NormalizedPath,
) -> Option<&'snapshot RouteState> {
    route_for_host(snapshot, &host_of(parts)?, method, path)
}

/// The route of a host that is already in lower case and has no port, a method and a canonical
/// path.
fn route_for_host<'snapshot>(
    snapshot: &'snapshot Arc<dyn PolicySnapshot>,
    host: &str,
    method: HttpMethod,
    path: &NormalizedPath,
) -> Option<&'snapshot RouteState> {
    let host = RouteHost::new(host).ok()?;
    snapshot.route(&host, method, path.canonical().as_str())
}

/// The host of the request in lower case, without a port.
fn host_of(parts: &Parts) -> Option<String> {
    let value = parts
        .headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| parts.uri.authority().map(Authority::as_str))?;
    let host = value
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(value, |(host, _port)| host);
    Some(host.to_ascii_lowercase())
}

fn request_id_of(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(&REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
}

/// Where the request of `route` goes and how it is delivered: the Service, protocol and timeouts
/// of its upstream, and the body limit, flags, retry policy and request timeout of the route.
/// Whether the upstream of the route gets the client's credentials, so that an anonymous route
/// that forwards the auth cookie needs the CSRF rule as an authenticated one does.
fn forwards_credentials(snapshot: &Arc<dyn PolicySnapshot>, route: &RouteState) -> bool {
    snapshot
        .upstream_by_id(route.fields.upstream_id())
        .is_some_and(|upstream| upstream.settings.forward_credentials())
}

fn target_of(upstream: &iam_domain::UpstreamState, route: &RouteState) -> UpstreamTarget {
    UpstreamTarget::new(upstream.name.clone(), route.id)
        .with_settings(&upstream.settings)
        .with_route(&route.fields)
}

/// The query string the upstream receives: none on a GraphQL route, whose operations travel in the
/// body only. Upstream frameworks normalise parameter names (leading spaces, `query[]`, `.`), so no
/// refusal list can tell which spelling an upstream would read as an operation; nothing is forwarded.
fn upstream_query(graphql: bool, parts: &Parts) -> Option<&str> {
    if graphql { None } else { parts.uri.query() }
}

/// The target of the upstream request: the canonical re-encoded path, so that the single decoding
/// of the upstream yields the bytes that were authorized, and the query as it came.
fn forwarded_uri(path: &NormalizedPath, query: Option<&str>) -> Option<Uri> {
    let canonical = path.canonical();
    let target = query.map_or_else(
        || canonical.as_str().to_owned(),
        |query| format!("{}?{query}", canonical.as_str()),
    );
    target.parse().ok()
}

fn stale() -> Response {
    stale_response("The policy snapshot is not proven fresh.")
}

/// 503 `iam_propagating` with `Retry-After: 1`.
fn propagating() -> Response {
    let problem = Problem {
        r#type: TYPE_IAM_PROPAGATING,
        ..Problem::new(StatusCode::SERVICE_UNAVAILABLE)
            .with_detail("The policy version the request names is not published here yet.")
    };
    let mut response = problem.into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// 503 `audit_unavailable` with `Retry-After: 1`: the audit lane cannot take the record of the
/// request, so the request does not run.
fn audit_unavailable() -> Response {
    let problem = Problem {
        r#type: TYPE_AUDIT_UNAVAILABLE,
        ..Problem::new(StatusCode::SERVICE_UNAVAILABLE)
            .with_detail("The audit record of this request cannot be stored right now.")
    };
    let mut response = problem.into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn malformed_path() -> Response {
    Problem {
        r#type: TYPE_MALFORMED_PATH,
        ..Problem::new(StatusCode::BAD_REQUEST).with_detail("The request path is not valid.")
    }
    .into_response()
}

fn no_route() -> Response {
    Problem::new(StatusCode::NOT_FOUND)
        .with_detail("No route matches the request.")
        .into_response()
}

fn unauthorized() -> Response {
    Problem::new(StatusCode::UNAUTHORIZED)
        .with_detail("A valid bearer token is required.")
        .into_response()
}

/// The 403 problem of a refusal. Its `type` is the reason code of the decision, which belongs to
/// the service of the route and names no operation of another one.
fn forbidden(reason: DecisionReason) -> Response {
    Problem {
        r#type: denial_type(reason),
        ..Problem::new(StatusCode::FORBIDDEN).with_detail("The caller may not do this.")
    }
    .into_response()
}

const fn denial_type(reason: DecisionReason) -> &'static str {
    match reason {
        DecisionReason::UnknownOperation => TYPE_UNKNOWN_OPERATION,
        DecisionReason::UnknownService => TYPE_UNKNOWN_SERVICE,
        DecisionReason::Allowed
        | DecisionReason::TokenMissing
        | DecisionReason::TokenInvalid
        | DecisionReason::TokenExpired
        | DecisionReason::TokenRevoked
        | DecisionReason::MalformedOperation
        | DecisionReason::PermissionMissing
        | DecisionReason::ScopeMissing
        | DecisionReason::LimitsExceeded
        | DecisionReason::Unavailable
        | DecisionReason::AuditModeWouldDeny => TYPE_PERMISSION_MISSING,
    }
}

/// The answer of the gateway when the forwarder returns no response.
fn failure(error: ForwardError) -> Response {
    match error {
        ForwardError::ConnectTimeout | ForwardError::ResponseTimeout => {
            Problem::new(StatusCode::GATEWAY_TIMEOUT).into_response()
        }
        ForwardError::BodyTooLarge => Problem::new(StatusCode::PAYLOAD_TOO_LARGE)
            .with_detail("The request body is above the limit of the route.")
            .into_response(),
        ForwardError::Overloaded => Problem {
            r#type: TYPE_UPSTREAM_OVERLOADED,
            ..Problem::new(StatusCode::SERVICE_UNAVAILABLE)
        }
        .into_response(),
        ForwardError::NotSent | ForwardError::NoEndpoint | ForwardError::Upstream => {
            Problem::new(StatusCode::BAD_GATEWAY).into_response()
        }
    }
}

#[cfg(test)]
mod tests;
