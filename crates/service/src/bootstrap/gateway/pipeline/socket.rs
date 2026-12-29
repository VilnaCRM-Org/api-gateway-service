//! The GraphQL subscription sockets of the pipeline (Story 11.3, FR-62).
//!
//! A `GET` upgrade on a route flagged `graphql` and `streaming` is not spliced like the streams
//! of Story 11.1: the gateway completes the handshake with the client itself, chooses the
//! subprotocol (`graphql-transport-ws` or `graphql-ws`; any other is 400 before the upgrade) and
//! speaks the protocol on the client side, so no upstream connection exists for a client that
//! has not authenticated.
//!
//! The socket then goes through these steps, each one closing it with its own code:
//!
//! 1. `connection_init` within `GRAPHQL_WS_INIT_TIMEOUT` (silence: 4408);
//! 2. the token of the upgrade request, or else the `authorization` member of the payload,
//!    verified on the published snapshot (missing or invalid: 4401);
//! 3. the route decision on the authenticated principal (denied: 4403; over the per-subject
//!    connection limit or the rate limit of the route: 4429);
//! 4. only now the upstream WebSocket, the `connection_init` without `authorization` (unless the
//!    upstream has `forwardCredentials = true`), the relay of its `connection_ack` and the
//!    registration of the connection in the stream registry.
//!
//! After that every `subscribe` or `start` message, and every query or mutation sent over the
//! socket, is authorized before it is forwarded and registered as an operation of the registry;
//! a denial answers its id with an `error` carrying `extensions.code = FORBIDDEN` and the socket
//! stays open, while an operation over the per-subject rate limit closes it with 4429. Every
//! decision, refusals before the upstream included, writes one access record. The registry decides an operation again like a stream (Story 11.2): when it is
//! denied the gateway sends `complete` upstream and `error` downstream, and a revoked session
//! closes the socket with 4403.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{
    SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL,
};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode};
use axum::response::Response;
use futures_util::future::OptionFuture;
use futures_util::{Sink, SinkExt as _, StreamExt as _};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use iam_application::{
    Authorization, GraphQlOperation, OperationVerdict, Principal, RouteRequest,
    SubscriptionAuthorizer, TracedOperation,
};
use iam_domain::{
    Credential, ForwardError, HttpMethod, NormalizedPath, PathNormalizer, PolicySnapshot,
    RouteState, UpstreamTarget,
};
use iam_infrastructure::SnapshotRevocationView;
use serde_json::{Map, Value};
use shared_logging::{Dependency, DependencyFailure, ErrorKind, Sensitive, log_failure};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::tungstenite::{Error as WsError, Message, Utf8Bytes};
use tracing::Instrument as _;

use super::access::{Observed, Started};
use super::headers::{self, Propagated};
use super::rate_limit::{self, ClientAddress};
use super::stream::earliest_expiry;
use super::{
    Admitted, Pipeline, PipelineAccessLog, Refusal, connection_limit, cors, forwarded_uri, host_of,
    permitted, principal_of, request_id_of, route_for_host, target_of, verdict_of,
};
use crate::bootstrap::gateway::graphql_ws::{
    self, CLOSE_DUPLICATE_ID, CLOSE_FORBIDDEN, CLOSE_INIT_TIMEOUT, CLOSE_INVALID_MESSAGE,
    CLOSE_TOO_MANY, CLOSE_UNAUTHORIZED, CLOSE_UNAVAILABLE, CODE_BAD_REQUEST, CODE_FORBIDDEN,
    CODE_RATE_LIMITED, CODE_TOO_MANY_OPERATIONS, CODE_UNAVAILABLE, ClientMessage, Handshake,
    Protocol, ServerEvent, Unacceptable,
};
use crate::bootstrap::gateway::streams::{CloseReason, Grant, StreamHandle, StreamRecord, Streams};
use crate::bootstrap::gateway::upstream::{Tunnel, TunnelSlot, tunnel};
use crate::http::authentication::credential as request_credential;

/// How long the close frame may take to reach a client that does not read.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

type Client = WebSocketStream<TokioIo<Upgraded>>;
type Upstream = WebSocketStream<Tunnel>;
type Ended = mpsc::UnboundedSender<(String, CloseReason)>;

/// Whether the request opens a GraphQL socket: a `GET` that asks for a WebSocket on a route
/// flagged `graphql` and `streaming`, on a pipeline that has a stream registry.
pub(super) fn opens(
    pipeline: &Pipeline,
    snapshot: &Arc<dyn PolicySnapshot>,
    parts: &Parts,
    method: HttpMethod,
    path: &NormalizedPath,
) -> bool {
    pipeline.streams.is_some()
        && method == HttpMethod::Get
        && graphql_ws::asks_for_websocket(&parts.headers)
        && super::route_of(snapshot, parts, method, path).is_some_and(|route| {
            let flags = route.fields.flags();
            flags.graphql() && flags.streaming() && !flags.federated()
        })
}

/// Admits the upgrade request: the subprotocol is chosen and the handshake checked before
/// anything else, and the cross-site rule of the route applies to a cookie that rides on the
/// upgrade. Nothing is authenticated here: that waits for `connection_init`.
pub(super) fn admit(
    snapshot: &Arc<dyn PolicySnapshot>,
    parts: &Parts,
    route: &RouteState,
    path: &NormalizedPath,
) -> Result<Admitted, Refusal> {
    let handshake = graphql_ws::accept(&parts.headers).map_err(refused)?;
    cors::csrf(parts, HttpMethod::Get, route)?;
    let upstream = snapshot
        .upstream_by_id(route.fields.upstream_id())
        .ok_or(Refusal::Failed(ForwardError::NoEndpoint))?;
    Ok(Admitted {
        target: target_of(upstream, route),
        uri: forwarded_uri(path, None).ok_or(Refusal::MalformedPath)?,
        principal: None,
        version: snapshot.version().value(),
        body: Body::empty(),
        stream: None,
        socket: Some(handshake),
        subgraph: None,
    })
}

const fn refused(unacceptable: Unacceptable) -> Refusal {
    match unacceptable {
        Unacceptable::Subprotocol => Refusal::BadRequest(
            "The WebSocket subprotocol must be graphql-transport-ws or graphql-ws.",
        ),
        Unacceptable::Handshake(detail) => Refusal::BadRequest(detail),
    }
}

/// Answers the upgrade `101` and runs the socket on a task of its own once the client's
/// connection is upgraded. A request that cannot be upgraded (HTTP/2) is answered 400.
pub(super) fn open(pipeline: &Pipeline, mut parts: Parts, handshake: &Handshake) -> Response {
    let Some(upgrade) = parts.extensions.remove::<OnUpgrade>() else {
        return super::graphql::bad_request("A GraphQL socket needs an HTTP/1.1 upgrade.");
    };
    let session = Session {
        pipeline: pipeline.clone(),
        host: host_of(&parts).unwrap_or_default(),
        parts,
        protocol: handshake.protocol(),
        subscriptions: SubscriptionAuthorizer::new(Arc::clone(&pipeline.authorizer)),
    };
    drop(tokio::spawn(session.run(upgrade).in_current_span()));
    handshake.response()
}

/// The published snapshot, while the pod is proven fresh.
fn fresh_snapshot(pipeline: &Pipeline) -> Option<Arc<dyn PolicySnapshot>> {
    let snapshot = pipeline.view.current()?;
    pipeline.freshness.is_fresh().then_some(snapshot)
}

/// The principal a credential proves on `snapshot`: its token is verified and checked against the
/// revocation sets of the snapshot. What the check learned is noted in `seen`, as on an HTTP
/// request.
async fn resolve_credential(
    pipeline: &Pipeline,
    snapshot: &Arc<dyn PolicySnapshot>,
    credential: &Credential,
    seen: &mut Observed,
) -> Result<Principal, Refusal> {
    let revocations = SnapshotRevocationView::over(Arc::clone(snapshot));
    let resolved = pipeline.tokens.resolve_with(&revocations, credential).await;
    seen.token(&resolved);
    principal_of(resolved)
}

/// Why a socket ends, and what the client is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// The gateway closes the socket with this code and reason.
    Close(u16, &'static str),
    /// The client is gone: there is nobody to tell.
    Gone,
}

const UNAVAILABLE: Ending = Ending::Close(CLOSE_UNAVAILABLE, "try again later");

/// What a message of the client does to the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    End,
}

/// What `connection_init` carried: the token of its payload and the payload the upstream is sent.
#[derive(Debug)]
struct Init {
    authorization: Option<Sensitive<String>>,
    payload: Option<Sensitive<Map<String, Value>>>,
}

/// What the connection knows once its client is authenticated and allowed.
#[derive(Debug)]
struct Admission {
    principal: Principal,
    /// The token the connection was authenticated with, for an upstream that takes credentials.
    token: Sensitive<String>,
    target: UpstreamTarget,
    forward_credentials: bool,
    version: i64,
    record: StreamRecord,
    grant: Grant,
}

/// What an operation is answered when it is not run: the code and the message of its `error`.
type Refused = (&'static str, &'static str);

const CANNOT_DECIDE: Refused = (CODE_UNAVAILABLE, "The operation cannot be decided now.");
const NOT_PERMITTED: Refused = (CODE_FORBIDDEN, "The operation is not permitted.");

/// Why an operation is not run: it is answered with an `error`, or the socket is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declined {
    /// The `error` that answers the id of the operation; the socket stays open.
    Reply(Refused),
    /// The socket ends.
    Close(Ending),
}

impl Declined {
    /// The `error` that answers the operation `id`; a decline that closes the socket is its ending.
    fn answer(self, protocol: Protocol, id: &str) -> Result<Message, Ending> {
        match self {
            Self::Reply((code, message)) => {
                Ok(graphql_ws::error_message(protocol, id, code, message))
            }
            Self::Close(ending) => Err(ending),
        }
    }
}

/// The ending of a subject over its rate limit: 4429, the close code of the other limits.
const RATE_LIMITED_CLOSE: Ending = Ending::Close(CLOSE_TOO_MANY, "rate limit exceeded");

/// What the registry holds about an operation that was allowed, and what decides it again.
type Registration = Box<(StreamRecord, Grant)>;

/// One socket.
#[derive(Debug)]
struct Session {
    pipeline: Pipeline,
    parts: Parts,
    host: String,
    protocol: Protocol,
    subscriptions: SubscriptionAuthorizer,
}

impl Session {
    /// Serves the socket once the connection of the client is upgraded; a connection that never
    /// is has nothing to serve.
    async fn run(self, upgrade: OnUpgrade) {
        let upgraded = upgrade.await.map_err(|error| log_not_upgraded(&error)).ok();
        let serving = upgraded.map(|upgraded| self.serve(upgraded));
        // log-policy: a connection that did not upgrade is logged above
        OptionFuture::from(serving).await.unwrap_or_default();
    }

    async fn serve(&self, upgraded: Upgraded) {
        let mut client = WebSocketStream::from_raw_socket(
            TokioIo::new(upgraded),
            Role::Server,
            Some(graphql_ws::socket_config()),
        )
        .await;
        match self.drive(&mut client).await {
            Ok(()) => goodbye(&mut client, None).await,
            Err(Ending::Close(code, reason)) => {
                goodbye(&mut client, Some(graphql_ws::close_frame(code, reason))).await;
            }
            Err(Ending::Gone) => {}
        }
    }

    async fn drive(&self, client: &mut Client) -> Result<(), Ending> {
        let init = self.await_init(client).await?;
        let authorization = init.authorization.as_ref();
        let authorization = authorization.map(|token| token.expose().as_str());
        let admission = self.admit(authorization).await?;
        let members = init.payload.as_ref().map(Sensitive::expose);
        let mut upstream = self.connect(&admission, members).await?;
        let ack = self.acknowledge(&mut upstream).await?;
        let streams = self.pipeline.streams.as_ref().ok_or(UNAVAILABLE)?;
        let connection = streams
            .registry()
            .open(admission.record.clone(), admission.grant.clone())
            .map_err(|_capped| Ending::Close(CLOSE_TOO_MANY, "too many streams"))?;
        send(client, ack).await?;
        streams.admit(connection.id()).await;
        let (ended, events) = mpsc::unbounded_channel();
        Serving {
            session: self,
            streams,
            admission,
            connection,
            operations: HashMap::new(),
            ended,
        }
        .run(client, &mut upstream, events)
        .await
    }

    /// Reads `connection_init` within the timeout.
    async fn await_init(&self, client: &mut Client) -> Result<Init, Ending> {
        tokio::time::timeout(self.pipeline.sockets.init_timeout, self.read_init(client))
            .await
            .map_err(|_elapsed| Ending::Close(CLOSE_INIT_TIMEOUT, "initialisation timeout"))?
    }

    async fn read_init(&self, client: &mut Client) -> Result<Init, Ending> {
        loop {
            // log-policy: an ended stream is the end of the socket, not an error
            let message = client.next().await.unwrap_or(Ok(Message::Close(None)));
            match message {
                Err(error) => return Err(read_failure(&error)),
                Ok(Message::Text(text)) => return self.first(text.as_str()),
                Ok(Message::Binary(_)) => {
                    return Err(Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message"));
                }
                Ok(Message::Close(_)) => return Err(Ending::Gone),
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => {}
            }
        }
    }

    /// The first message of a connection must be `connection_init`.
    fn first(&self, text: &str) -> Result<Init, Ending> {
        match graphql_ws::decode_client(self.protocol, text) {
            Ok(ClientMessage::Init {
                authorization,
                payload,
            }) => Ok(Init {
                authorization,
                payload,
            }),
            Ok(_other) => Err(Ending::Close(CLOSE_UNAUTHORIZED, "unauthorized")),
            Err(_malformed) => Err(Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message")),
        }
    }

    /// Authenticates the connection and decides its route; the snapshot is dropped before the
    /// upstream is reached. A refusal before the route decision (a blank, invalid or revoked
    /// credential, a route that the fresh snapshot no longer holds) writes its own access record,
    /// as the HTTP pipeline does.
    async fn admit(&self, init_authorization: Option<&str>) -> Result<Admission, Ending> {
        let started = self.began();
        let mut seen = Observed::default();
        let credential = SubscriptionAuthorizer::connection_credential(
            request_credential(&self.parts.headers),
            init_authorization,
        );
        if credential.is_blank() {
            return Err(self.refuse(started, seen, Refusal::Unauthorized));
        }
        let current = self.pipeline.view.current();
        seen.published(current.as_ref().map(|snapshot| snapshot.version().value()));
        let Some(snapshot) = current.filter(|_| self.pipeline.freshness.is_fresh()) else {
            return Err(self.refuse(started, seen, Refusal::Stale));
        };
        seen.snapshot(&snapshot);
        let resolved = resolve_credential(&self.pipeline, &snapshot, &credential, &mut seen).await;
        let principal = match resolved {
            Ok(principal) => principal,
            Err(refusal) => return Err(self.refuse(started, seen, refusal)),
        };
        seen.subject(principal.subject());
        if connection_limit::claim(&self.parts, &principal).is_err() {
            return Err(self.refuse(started, seen, Refusal::ConnectionLimit));
        }
        let Ok(path) = PathNormalizer::normalize(self.parts.uri.path()) else {
            return Err(self.refuse(started, seen, Refusal::MalformedPath));
        };
        let Some(route) = route_for_host(&snapshot, &self.host, HttpMethod::Get, &path) else {
            return Err(self.refuse(started, seen, Refusal::NoRoute));
        };
        seen.route(&snapshot, route);
        let key = self
            .decide_connection(started, seen, (&snapshot, route, &path), &principal)
            .await?;
        self.admission((&snapshot, route), principal, &credential, key)
    }

    /// Writes the access record of a refusal before the route decision and the ending that the
    /// client is told.
    fn refuse(&self, started: Option<Started>, seen: Observed, refusal: Refusal) -> Ending {
        self.record(
            started,
            seen,
            Some(&refusal),
            StatusCode::SWITCHING_PROTOCOLS,
        );
        ending_of(refusal)
    }

    /// What the connection knows once its client is authenticated and allowed.
    fn admission(
        &self,
        (snapshot, route): (&Arc<dyn PolicySnapshot>, &RouteState),
        principal: Principal,
        credential: &Credential,
        key: Option<String>,
    ) -> Result<Admission, Ending> {
        let upstream = snapshot
            .upstream_by_id(route.fields.upstream_id())
            .ok_or(UNAVAILABLE)?;
        let streams = self.pipeline.streams.as_ref().ok_or(UNAVAILABLE)?;
        let record = StreamRecord {
            required_keys: key.into_iter().collect(),
            token_expires_at: streams.expiry_of(Some(principal.expires_at())),
            ..record_of(&principal, snapshot, route, streams)
        };
        Ok(Admission {
            token: Sensitive::new(credential.expose().to_owned()),
            target: target_of(upstream, route),
            forward_credentials: upstream.settings.forward_credentials(),
            version: snapshot.version().value(),
            grant: self.grant(&principal, None),
            record,
            principal,
        })
    }

    /// Decides the route for the authenticated principal, once per connection, and writes the
    /// access record of the decision, allowed or denied. The key the decision was made on comes
    /// back for the registry.
    async fn decide_connection(
        &self,
        started: Option<Started>,
        mut seen: Observed,
        (snapshot, route, path): (&Arc<dyn PolicySnapshot>, &RouteState, &NormalizedPath),
        principal: &Principal,
    ) -> Result<Option<String>, Ending> {
        let request = self.request(snapshot, route, path);
        let decided = self
            .decide_route(&request, route, principal, &mut seen)
            .await;
        let key = seen.required_key().map(str::to_owned);
        self.record(
            started,
            seen,
            decided.as_ref().err(),
            StatusCode::SWITCHING_PROTOCOLS,
        );
        decided.map(|()| key).map_err(ending_of)
    }

    /// The per-subject rate limit and the authorization of the route for the authenticated
    /// principal, with what the access record of the decision needs noted in `seen`: the same
    /// steps, in the same order, as an HTTP request on the route.
    async fn decide_route(
        &self,
        request: &RouteRequest<'_>,
        route: &RouteState,
        principal: &Principal,
        seen: &mut Observed,
    ) -> Result<(), Refusal> {
        rate_limit::subject(
            self.pipeline.rate_limits.as_ref(),
            &self.parts,
            request.snapshot,
            route,
            principal,
        )
        .await?;
        let traced = self.subscriptions.authorize_route(request, principal).await;
        seen.decision(traced.trace, traced.denied);
        seen.audit_mode(matches!(traced.authorization, Authorization::WouldDeny(_)));
        seen.hold_audit_slot(traced.audit_slot);
        permitted(traced.authorization)
    }

    /// Notes the start of a decision of the socket for its access record, when the pipeline logs.
    fn began(&self) -> Option<Started> {
        self.pipeline
            .access_log
            .as_ref()
            .map(|_log| PipelineAccessLog::begin(&self.parts))
    }

    /// Writes the access record of one decision of the socket: an allow when `refusal` is `None`
    /// (with `allowed` as the status it stands for), otherwise the deny and the status of the
    /// answer that an HTTP request refused for the same reason gets.
    fn record(
        &self,
        started: Option<Started>,
        seen: Observed,
        refusal: Option<&Refusal>,
        allowed: StatusCode,
    ) {
        let (Some(log), Some(started)) = (self.pipeline.access_log.as_ref(), started) else {
            return;
        };
        let status = refusal.map_or(allowed, |refusal| Response::from(*refusal).status());
        let verdict = verdict_of(refusal, &seen);
        log.finish_decision(started, seen, verdict, status.as_u16());
    }

    fn path(&self) -> Result<NormalizedPath, Ending> {
        PathNormalizer::normalize(self.parts.uri.path())
            .map_err(|_rule| Ending::Close(CLOSE_FORBIDDEN, "forbidden"))
    }

    fn request<'request>(
        &'request self,
        snapshot: &'request Arc<dyn PolicySnapshot>,
        route: &'request RouteState,
        path: &'request NormalizedPath,
    ) -> RouteRequest<'request> {
        RouteRequest {
            snapshot,
            service: route.fields.service(),
            enforcement: route.fields.enforcement(),
            method: HttpMethod::Get,
            path,
            request_id: request_id_of(&self.parts.headers),
        }
    }

    fn grant(&self, principal: &Principal, operation: Option<Arc<GraphQlOperation>>) -> Grant {
        Grant {
            principal: Some(principal.clone()),
            host: self.host.clone(),
            method: HttpMethod::Get,
            path: self.parts.uri.path().to_owned(),
            operation,
        }
    }

    /// Opens the upstream WebSocket and sends it the `connection_init`.
    async fn connect(
        &self,
        admission: &Admission,
        payload: Option<&Map<String, Value>>,
    ) -> Result<Upstream, Ending> {
        let (slot, tunnel) = tunnel();
        let request = self.upstream_request(admission, slot)?;
        let answered = self
            .pipeline
            .forwarder
            .forward(admission.target.clone(), request)
            .await
            // log-policy: the forwarder logs why an upstream did not answer
            .map_err(|_failed| UNAVAILABLE)?;
        self.verify(&answered)?;
        // log-policy: the task that upgrades the connection logs why there is no tunnel
        let tunnel = tunnel.await.map_err(|_refused| UNAVAILABLE)?;
        let mut upstream = WebSocketStream::from_raw_socket(
            tunnel,
            Role::Client,
            Some(graphql_ws::upstream_config()),
        )
        .await;
        let init = graphql_ws::upstream_init(
            payload,
            Some(admission.token.expose()),
            admission.forward_credentials,
        );
        push(&mut upstream, init).await?;
        Ok(upstream)
    }

    /// The upgrade request to the upstream: the headers of the client's handshake, rewritten like
    /// those of any admitted request, and the subprotocol the gateway chose. Extensions are not
    /// offered, since the gateway reads every frame.
    fn upstream_request(&self, admission: &Admission, slot: TunnelSlot) -> Result<Request, Ending> {
        let path = self.path()?;
        let uri = forwarded_uri(&path, None).ok_or(UNAVAILABLE)?;
        let (mut parts, ()) = Request::new(()).into_parts();
        parts.method = Method::GET;
        parts.uri = uri;
        parts.headers.clone_from(&self.parts.headers);
        if let Some(client) = self.parts.extensions.get::<ClientAddress>().copied() {
            parts.extensions.insert(client);
        }
        headers::rewrite(
            &mut parts,
            &Propagated {
                principal: &admission.principal,
                version: admission.version,
                forward_credentials: admission.forward_credentials,
            },
        );
        parts.headers.remove(SEC_WEBSOCKET_EXTENSIONS);
        parts.headers.insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(self.protocol.name()),
        );
        let mut request = Request::from_parts(parts, Body::empty());
        request.extensions_mut().insert(slot);
        Ok(request)
    }

    /// The upstream must switch protocols, prove it read this handshake and speak the subprotocol
    /// that was chosen.
    fn verify(&self, answered: &Response) -> Result<(), Ending> {
        let key = self
            .parts
            .headers
            .get(SEC_WEBSOCKET_KEY)
            .map(HeaderValue::as_bytes)
            .ok_or(UNAVAILABLE)?;
        let expected = derive_accept_key(key);
        let accepted = answered
            .headers()
            .get(SEC_WEBSOCKET_ACCEPT)
            .and_then(|value| value.to_str().ok())
            == Some(expected.as_str());
        let protocol = answered
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            == Some(self.protocol.name());
        if answered.status() == StatusCode::SWITCHING_PROTOCOLS && accepted && protocol {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }

    /// Waits for the `connection_ack` of the upstream, which is relayed unchanged.
    async fn acknowledge(&self, upstream: &mut Upstream) -> Result<Message, Ending> {
        let wait = async {
            loop {
                match upstream.next().await {
                    Some(Ok(Message::Text(text))) => {
                        return match graphql_ws::decode_server(text.as_str()) {
                            ServerEvent::Ack => Ok(Message::Text(text)),
                            ServerEvent::Ended(_) | ServerEvent::Other => Err(UNAVAILABLE),
                        };
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                    Some(Err(error)) => {
                        log_not_acknowledged(&error);
                        return Err(UNAVAILABLE);
                    }
                    Some(Ok(Message::Binary(_) | Message::Close(_))) | None => {
                        return Err(UNAVAILABLE);
                    }
                }
            }
        };
        tokio::time::timeout(self.pipeline.sockets.init_timeout, wait)
            .await
            .map_err(|_elapsed| UNAVAILABLE)?
    }

    /// Decides an operation on the published snapshot: what a request for it would be answered,
    /// and what the registry needs to decide it again. The decision, allowed or denied, is written
    /// to the access log like the decision of an HTTP request.
    async fn decide(
        &self,
        admission: &Admission,
        operation: GraphQlOperation,
    ) -> Result<Registration, Declined> {
        let started = self.began();
        let mut seen = Observed::default();
        let decided = self.decide_on(admission, operation, &mut seen).await;
        let refusal = decided.as_ref().err().map(|(_declined, refusal)| refusal);
        self.record(started, seen, refusal, StatusCode::OK);
        decided.map_err(|(declined, _refusal)| declined)
    }

    async fn decide_on(
        &self,
        admission: &Admission,
        operation: GraphQlOperation,
        seen: &mut Observed,
    ) -> Result<Registration, (Declined, Refusal)> {
        let cannot = (Declined::Reply(CANNOT_DECIDE), Refusal::Stale);
        let denied = (Declined::Reply(NOT_PERMITTED), Refusal::NoRoute);
        let streams = self.pipeline.streams.as_ref().ok_or(cannot)?;
        let snapshot = fresh_snapshot(&self.pipeline).ok_or(cannot)?;
        seen.snapshot(&snapshot);
        let path = self
            .path()
            .map_err(|_ending| (Declined::Reply(NOT_PERMITTED), Refusal::MalformedPath))?;
        let route = route_for_host(&snapshot, &self.host, HttpMethod::Get, &path).ok_or(denied)?;
        seen.route(&snapshot, route);
        let principal = &admission.principal;
        seen.subject(principal.subject());
        rate_limit::subject(
            self.pipeline.rate_limits.as_ref(),
            &self.parts,
            &snapshot,
            route,
            principal,
        )
        .await
        .map_err(|refusal| (Declined::Close(RATE_LIMITED_CLOSE), refusal))?;
        let request = self.request(&snapshot, route, &path);
        let traced = self
            .subscriptions
            .authorize_operation_traced(&request, principal, &operation)
            .await;
        let refusal = refusal_of(&traced);
        match noted(seen, traced) {
            OperationVerdict::Allowed { keys, .. } => {
                let record = StreamRecord {
                    required_keys: keys,
                    ..record_of(principal, &snapshot, route, streams)
                };
                let grant = self.grant(principal, Some(Arc::new(operation)));
                Ok(Box::new((record, grant)))
            }
            OperationVerdict::Forbidden(_reason) => Err((Declined::Reply(NOT_PERMITTED), refusal)),
            OperationVerdict::RateLimited => Err((
                Declined::Reply((CODE_RATE_LIMITED, "Too many operations were parsed.")),
                refusal,
            )),
            OperationVerdict::Unavailable => Err((Declined::Reply(CANNOT_DECIDE), refusal)),
        }
    }
}

/// Notes what the decision of an operation knows for its access record and hands back the verdict.
fn noted(seen: &mut Observed, traced: TracedOperation) -> OperationVerdict {
    seen.decision(traced.trace, traced.denied);
    seen.audit_mode(matches!(
        traced.authorization,
        Some(Authorization::WouldDeny(_))
    ));
    seen.hold_audit_slot(traced.audit_slot);
    traced.verdict
}

/// The refusal that an HTTP request with the verdict of `traced` would be answered with; the
/// access record of the operation names its reason and status.
const fn refusal_of(traced: &TracedOperation) -> Refusal {
    match (&traced.verdict, traced.authorization) {
        (OperationVerdict::Forbidden(reason), _) => Refusal::Forbidden(*reason),
        (OperationVerdict::RateLimited, _) => Refusal::RateLimited(0),
        (_, Some(Authorization::AuditUnavailable)) => Refusal::AuditUnavailable,
        _ => Refusal::Stale,
    }
}

/// How the socket ends for a refusal: a missing or refused credential is 4401, a denial, an
/// unknown route, a malformed path or a cross-site request is 4403, a rate limit or a subject at
/// its connection limit is 4429, and every refusal that says the gateway cannot answer now is 1013.
/// The match names every variant, so a new refusal cannot end the socket by accident.
const fn ending_of(refusal: Refusal) -> Ending {
    match refusal {
        Refusal::Unauthorized => Ending::Close(CLOSE_UNAUTHORIZED, "unauthorized"),
        Refusal::NoRoute
        | Refusal::MalformedPath
        | Refusal::CorsRejected
        | Refusal::CsrfRejected
        | Refusal::TrustedDocumentRequired
        | Refusal::TestToken
        | Refusal::SyntheticTenant
        | Refusal::Forbidden(_) => Ending::Close(CLOSE_FORBIDDEN, "forbidden"),
        Refusal::RateLimited(_) => RATE_LIMITED_CLOSE,
        Refusal::ConnectionLimit => Ending::Close(CLOSE_TOO_MANY, "too many connections"),
        Refusal::Stale
        | Refusal::Propagating
        | Refusal::AuditUnavailable
        | Refusal::BadRequest(_)
        | Refusal::PersistedQueryNotFound
        | Refusal::MethodNotAllowed
        | Refusal::UnsupportedMediaType
        | Refusal::PayloadTooLarge
        | Refusal::Preflight
        | Refusal::Failed(_) => UNAVAILABLE,
    }
}

/// What the registry holds about the connection or an operation of `principal` on `route`.
fn record_of(
    principal: &Principal,
    snapshot: &Arc<dyn PolicySnapshot>,
    route: &RouteState,
    streams: &Streams,
) -> StreamRecord {
    StreamRecord {
        subject: Some(principal.subject().to_string()),
        session: principal
            .session()
            .map(|session| session.as_str().to_owned()),
        required_keys: Vec::new(),
        scope: "global".to_owned(),
        token_expires_at: Some(principal.expires_at()),
        assignment_expires_at: earliest_expiry(snapshot, principal, streams.now()),
        version: snapshot.version().value(),
        route: Some(route.id),
        service: Some(route.fields.service().clone()),
    }
}

/// An operation that is open on the socket: its registration, and the task that tells the socket
/// when the registry ends it.
#[derive(Debug)]
struct OpenOperation {
    _handle: StreamHandle,
    watcher: AbortHandle,
}

impl Drop for OpenOperation {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

fn watch(id: &str, handle: StreamHandle, ended: &Ended) -> OpenOperation {
    let closed = handle.closed();
    let id = id.to_owned();
    let ended = ended.clone();
    let task = tokio::spawn(async move {
        let reason = closed.await;
        drop(ended.send((id, reason)));
    });
    OpenOperation {
        _handle: handle,
        watcher: task.abort_handle(),
    }
}

/// What happened to the socket.
enum Event {
    /// The registry closed the connection.
    Closed(CloseReason),
    /// The registry ended an operation.
    Operation(String),
    /// The client sent a frame, or its side ended.
    Client(Option<Result<Message, WsError>>),
    /// The upstream sent a frame, or its side ended.
    Upstream(Option<Result<Message, WsError>>),
}

/// Waits for the first thing that happens to the connection.
async fn next_event(
    connection: &StreamHandle,
    client: &mut Client,
    upstream: &mut Upstream,
    events: &mut mpsc::UnboundedReceiver<(String, CloseReason)>,
) -> Event {
    tokio::select! {
        reason = connection.closed() => Event::Closed(reason),
        Some((id, _reason)) = events.recv() => Event::Operation(id),
        message = client.next() => Event::Client(message),
        message = upstream.next() => Event::Upstream(message),
    }
}

/// The socket after its connection was registered.
struct Serving<'session> {
    session: &'session Session,
    streams: &'session Arc<Streams>,
    admission: Admission,
    connection: StreamHandle,
    operations: HashMap<String, OpenOperation>,
    ended: Ended,
}

impl Serving<'_> {
    async fn run(
        mut self,
        client: &mut Client,
        upstream: &mut Upstream,
        mut events: mpsc::UnboundedReceiver<(String, CloseReason)>,
    ) -> Result<(), Ending> {
        loop {
            if self.step(client, upstream, &mut events).await? == Flow::End {
                return Ok(());
            }
        }
    }

    /// Waits for the next thing that happens to the socket and handles it.
    async fn step(
        &mut self,
        client: &mut Client,
        upstream: &mut Upstream,
        events: &mut mpsc::UnboundedReceiver<(String, CloseReason)>,
    ) -> Result<Flow, Ending> {
        match next_event(&self.connection, client, upstream, events).await {
            Event::Closed(reason) => {
                Err(Ending::Close(close_code(reason), "closed by the gateway"))
            }
            Event::Operation(id) => {
                self.finished(client, upstream, &id).await?;
                Ok(Flow::Continue)
            }
            Event::Client(message) => self.client_message(client, upstream, message).await,
            Event::Upstream(message) => {
                self.upstream_message(client, message).await?;
                Ok(Flow::Continue)
            }
        }
    }

    /// The registry ended the operation `id`: the upstream is told to complete it and the client
    /// gets the `error`.
    async fn finished(
        &mut self,
        client: &mut Client,
        upstream: &mut Upstream,
        id: &str,
    ) -> Result<(), Ending> {
        let ended = self
            .operations
            .remove(id)
            .map(|_open| self.end_operation(client, upstream, id));
        // log-policy: an operation that is not open has nothing to end
        OptionFuture::from(ended).await.unwrap_or(Ok(()))
    }

    async fn end_operation(
        &self,
        client: &mut Client,
        upstream: &mut Upstream,
        id: &str,
    ) -> Result<(), Ending> {
        let protocol = self.session.protocol;
        push(upstream, graphql_ws::complete_message(protocol, id)).await?;
        let error = graphql_ws::error_message(
            protocol,
            id,
            CODE_FORBIDDEN,
            "The operation is no longer permitted.",
        );
        send(client, error).await
    }

    async fn client_message(
        &mut self,
        client: &mut Client,
        upstream: &mut Upstream,
        message: Option<Result<Message, WsError>>,
    ) -> Result<Flow, Ending> {
        let message = match message.unwrap_or(Ok(Message::Close(None))) {
            Ok(message) => message,
            Err(error) => return Err(read_failure(&error)),
        };
        self.connection.activity().touch();
        match message {
            Message::Text(text) => self.text(client, upstream, text).await,
            Message::Binary(_) => Err(Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message")),
            Message::Close(_) => Ok(Flow::End),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => Ok(Flow::Continue),
        }
    }

    async fn text(
        &mut self,
        client: &mut Client,
        upstream: &mut Upstream,
        text: Utf8Bytes,
    ) -> Result<Flow, Ending> {
        let protocol = self.session.protocol;
        let decoded = graphql_ws::decode_client(protocol, text.as_str())
            .map_err(|_malformed| Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message"))?;
        match decoded {
            ClientMessage::Init { .. } => Err(Ending::Close(
                CLOSE_TOO_MANY,
                "too many initialisation requests",
            )),
            ClientMessage::Ping => {
                send(client, graphql_ws::pong_message()).await?;
                Ok(Flow::Continue)
            }
            ClientMessage::Pong => {
                if protocol == Protocol::Transport {
                    push(upstream, Message::Text(text)).await?;
                }
                Ok(Flow::Continue)
            }
            ClientMessage::Terminate => Ok(Flow::End),
            ClientMessage::Stop { id } => {
                if self.operations.remove(&id).is_some() {
                    push(upstream, Message::Text(text)).await?;
                }
                Ok(Flow::Continue)
            }
            ClientMessage::Operation { id, operation } => {
                self.start(client, upstream, (id, operation), text).await?;
                Ok(Flow::Continue)
            }
        }
    }

    /// A `subscribe` or `start`: the operation is decided, registered and only then forwarded.
    async fn start(
        &mut self,
        client: &mut Client,
        upstream: &mut Upstream,
        (id, operation): (String, Result<GraphQlOperation, &'static str>),
        text: Utf8Bytes,
    ) -> Result<(), Ending> {
        let protocol = self.session.protocol;
        if self.operations.contains_key(&id) {
            return Err(Ending::Close(
                CLOSE_DUPLICATE_ID,
                "subscriber already exists",
            ));
        }
        let operation = match operation {
            Ok(operation) => operation,
            Err(detail) => {
                let error = graphql_ws::error_message(protocol, &id, CODE_BAD_REQUEST, detail);
                return send(client, error).await;
            }
        };
        if self.operations.len() >= self.session.pipeline.sockets.max_subscriptions {
            let error = graphql_ws::error_message(
                protocol,
                &id,
                CODE_TOO_MANY_OPERATIONS,
                "The socket holds the most operations it may.",
            );
            return send(client, error).await;
        }
        match self.session.decide(&self.admission, operation).await {
            Ok(registration) => {
                let (record, grant) = *registration;
                let handle = self.streams.registry().open_operation(record, grant);
                self.streams.admit(handle.id()).await;
                let open = watch(&id, handle, &self.ended);
                self.operations.insert(id, open);
                push(upstream, Message::Text(text)).await
            }
            Err(declined) => send(client, declined.answer(protocol, &id)?).await,
        }
    }

    /// A message of the upstream passes through unchanged; its type is read only to know when an
    /// operation ended, and the socket ends with the upstream.
    async fn upstream_message(
        &mut self,
        client: &mut Client,
        message: Option<Result<Message, WsError>>,
    ) -> Result<(), Ending> {
        let message = message.and_then(Result::ok).unwrap_or(Message::Close(None));
        self.connection.activity().touch();
        match message {
            Message::Text(text) => {
                if let ServerEvent::Ended(id) = graphql_ws::decode_server(text.as_str()) {
                    self.operations.remove(&id);
                }
                send(client, Message::Text(text)).await
            }
            Message::Binary(bytes) => send(client, Message::Binary(bytes)).await,
            Message::Close(_) => Err(Ending::Close(CLOSE_UNAVAILABLE, "upstream ended")),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => Ok(()),
        }
    }
}

/// The close code of a connection the registry closed: a revoked session or a policy that no
/// longer allows the route is 4403, any other reason keeps its code.
const fn close_code(reason: CloseReason) -> u16 {
    match reason {
        CloseReason::Revoked => CLOSE_FORBIDDEN,
        CloseReason::TokenExpired
        | CloseReason::Fenced
        | CloseReason::Idle
        | CloseReason::GoingAway => reason.code(),
    }
}

/// How a failed read ends the socket: a closed or broken connection leaves nobody to tell, any
/// other failure is a frame that does not decode or is too large.
const fn read_failure(error: &WsError) -> Ending {
    match error {
        WsError::ConnectionClosed | WsError::AlreadyClosed | WsError::Io(_) => Ending::Gone,
        WsError::Tls(_)
        | WsError::Capacity(_)
        | WsError::Protocol(_)
        | WsError::WriteBufferFull(_)
        | WsError::Utf8(_)
        | WsError::AttackAttempt
        | WsError::Url(_)
        | WsError::Http(_)
        | WsError::HttpFormat(_) => Ending::Close(CLOSE_INVALID_MESSAGE, "invalid message"),
    }
}

/// Closes the socket of the client within [`CLOSE_GRACE`]: the close frame goes out, and what the
/// client still sends is read away until it ends, so that closing the connection with unread
/// bytes does not reset it before the client has read the frame.
async fn goodbye(client: &mut Client, frame: Option<CloseFrame>) {
    let closing = async {
        // log-policy: the socket ends here, and its end was decided before
        drop(client.close(frame).await);
        let mut sink = [0_u8; 1024];
        while matches!(client.get_mut().read(&mut sink).await, Ok(read) if read > 0) {}
    };
    // log-policy: a client that sends on after the grace is cut off, as documented
    drop(tokio::time::timeout(CLOSE_GRACE, closing).await);
}

fn log_not_acknowledged(error: &WsError) {
    let operation = "subscription.acknowledge";
    let failure = DependencyFailure::caused_by(operation, Dependency::Upstream, error)
        .or_kind(ErrorKind::ConnectionLost);
    log_failure!(WARN, failure, "an upstream did not accept a subscription");
}

fn log_not_sent(error: &WsError) {
    let failure = DependencyFailure::caused_by("subscription.send", Dependency::Upstream, error)
        .or_kind(ErrorKind::ConnectionLost);
    log_failure!(
        WARN,
        failure,
        "a message did not reach the upstream of a subscription"
    );
}

fn log_not_upgraded(error: &hyper::Error) {
    let failure = DependencyFailure::caused_by("connection.upgrade", Dependency::Client, error)
        .or_kind(ErrorKind::ConnectionLost);
    log_failure!(WARN, failure, "the connection of a client did not upgrade");
}

/// Sends a message to the upstream; an upstream that cannot take it is unavailable, and the client
/// is told so.
async fn push<S>(upstream: &mut S, message: Message) -> Result<(), Ending>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    upstream.send(message).await.map_err(|error| {
        log_not_sent(&error);
        UNAVAILABLE
    })
}

/// Sends a message to the client; a socket that cannot take it is gone.
async fn send<S>(socket: &mut S, message: Message) -> Result<(), Ending>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    // log-policy: a client that goes away is routine
    socket.send(message).await.map_err(|_failed| Ending::Gone)
}

#[cfg(test)]
mod tests;
