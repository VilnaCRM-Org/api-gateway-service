//! The access record of the pipeline: the last step, after the response (Story 14.1, FR-50).
//!
//! The pipeline collects what it learns about a request while it decides it, in [`Observed`], and
//! hands the facts to the [`AccessRecorder`] once the response is built. Recording never waits and
//! never changes the response: the channel send of the recorder fails by dropping and counting.
//!
//! A record holds the route template and never the concrete path, the first 8 hexadecimal
//! characters of the credential digest and never the credential, and no cookie, header or body.

use std::sync::Arc;

use axum::http::header::CONTENT_LENGTH;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Response};
use iam_application::{
    AccessFacts, AccessRecorder, AuditGate, AuditSlot, DecisionTrace, RequestFacts, ResponseFacts,
    RouteFacts, VerdictFacts,
};
use iam_domain::{
    Decision, DecisionReason, PolicySnapshot, RouteState, ServiceName, SubjectId, TokenIdentity,
    TokenRejection, UpstreamName,
};
use iam_infrastructure::credential_digest_prefix;
use shared_domain::{Clock, UuidGenerator};
use tokio::time::Instant;

use super::rate_limit::ClientAddress;
use crate::http::authentication::credential;
use crate::http::request_id::REQUEST_ID_HEADER;

/// What the pipeline learned about a request while it decided it.
#[derive(Debug, Default)]
pub(super) struct Observed {
    route: Option<RouteFacts>,
    subject: Option<SubjectId>,
    token_refusal: Option<DecisionReason>,
    policy_version: Option<i64>,
    trace: DecisionTrace,
    denied: Vec<String>,
    audit_slot: Option<AuditSlot>,
    would_deny: bool,
    viewed: bool,
    published_version: Option<i64>,
}

impl Observed {
    /// The snapshot that the request is decided on.
    pub(super) fn snapshot(&mut self, snapshot: &Arc<dyn PolicySnapshot>) {
        self.policy_version = Some(snapshot.version().value());
    }

    /// The route the request matched and the registered name of its upstream.
    pub(super) fn route(&mut self, snapshot: &Arc<dyn PolicySnapshot>, route: &RouteState) {
        let upstream = snapshot
            .upstream_by_id(route.fields.upstream_id())
            .map(|upstream| upstream.name.to_string());
        self.route = Some(RouteFacts {
            id: Some(route.id.as_uuid()),
            template: route.fields.path_pattern().as_str().to_owned(),
            upstream,
            subgraph: None,
        });
    }

    /// The request bypasses the router (Story 8.6 of issue #27): the record names the upstream that
    /// answers it, the one `subgraph` is bound to, in place of the route's router upstream, and
    /// the subgraph itself.
    pub(super) fn bypassed(&mut self, upstream: &UpstreamName, subgraph: &ServiceName) {
        if let Some(route) = self.route.as_mut() {
            route.upstream = Some(upstream.to_string());
            route.subgraph = Some(subgraph.to_string());
        }
    }

    /// The subject of an authenticated caller whose token was resolved earlier, as on a socket.
    pub(super) fn subject(&mut self, subject: &SubjectId) {
        self.subject = Some(subject.clone());
    }

    /// The outcome of resolving the token: the subject it proved or why it was refused.
    pub(super) fn token(&mut self, resolved: &Result<TokenIdentity, TokenRejection>) {
        match resolved {
            Ok(identity) => self.subject = Some(identity.subject().clone()),
            Err(rejection) => self.token_refusal = Some(DecisionReason::from(*rejection)),
        }
    }

    /// What the decision knows about the key it was made on and the keys it denied.
    pub(super) fn decision(&mut self, trace: DecisionTrace, denied: Vec<String>) {
        self.trace = trace;
        self.denied = denied;
    }

    /// Notes that the route is in audit mode and the decision would have denied the request.
    pub(super) const fn audit_mode(&mut self, would_deny: bool) {
        self.would_deny = would_deny;
    }

    /// Whether a route in audit mode forwarded a request that the decision denied.
    pub(super) const fn would_deny(&self) -> bool {
        self.would_deny
    }

    /// Keeps the audit slot that the decision reserved for the record of this request. The slot
    /// goes back to the gate when the record is written, or when the request ends without one
    /// because the client went away and the handler future was dropped.
    pub(super) fn hold_audit_slot(&mut self, slot: Option<AuditSlot>) {
        self.audit_slot = slot;
    }

    /// Notes what the view of the pod published when the request asked for it: the version of the
    /// published snapshot, or nothing when none was published. The request is decided on it only
    /// when the pod is fresh, which [`Self::snapshot`] notes.
    pub(super) const fn published(&mut self, version: Option<i64>) {
        self.viewed = true;
        self.published_version = version;
    }

    /// The version that the answer to the request names: the snapshot it was decided on, else the
    /// published one. `view` asks the pod for the published version when the view was not asked
    /// before.
    pub(super) fn answer_version(&self, view: impl FnOnce() -> Option<i64>) -> Option<i64> {
        match (self.policy_version, self.viewed) {
            (Some(version), _) => Some(version),
            (None, true) => self.published_version,
            (None, false) => view(),
        }
    }

    /// The permission key that the decision required, when it knows one.
    pub(super) fn required_key(&self) -> Option<&str> {
        self.trace.permission_key.as_deref()
    }

    /// Why the token was refused, when it was.
    pub(super) const fn token_refusal(&self) -> Option<DecisionReason> {
        self.token_refusal
    }
}

/// A request whose record is not written yet.
#[derive(Debug)]
pub(super) struct Started {
    at: Instant,
    request: RequestFacts,
}

/// The access log step: the recorder and the ports that stamp a record.
#[derive(Debug)]
pub struct PipelineAccessLog {
    recorder: Arc<AccessRecorder>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn UuidGenerator>,
    audit_gate: Option<Arc<AuditGate>>,
}

impl PipelineAccessLog {
    /// The step over `recorder`; the time of a record comes from `clock` and its decision id from
    /// `ids`.
    #[must_use]
    pub fn new(
        recorder: Arc<AccessRecorder>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn UuidGenerator>,
    ) -> Self {
        Self {
            recorder,
            clock,
            ids,
            audit_gate: None,
        }
    }

    /// The same step, whose pipeline refuses the requests that need an audit record while `gate`
    /// is closed (Story 14.2, audit-or-deny).
    #[must_use]
    pub fn with_audit_gate(mut self, gate: Arc<AuditGate>) -> Self {
        self.audit_gate = Some(gate);
        self
    }

    /// The gate of the audit lane, when the log has one.
    #[must_use]
    pub fn audit_gate(&self) -> Option<Arc<AuditGate>> {
        self.audit_gate.clone()
    }

    /// Notes the request as it arrives.
    pub(super) fn begin(parts: &Parts) -> Started {
        Started {
            at: Instant::now(),
            request: RequestFacts {
                method: parts.method.as_str().to_owned(),
                host: super::host_of(parts).unwrap_or_default(),
                request_id: header_text(&parts.headers, REQUEST_ID_HEADER.as_str()),
                bytes_in: announced_length(&parts.headers),
                credential_digest_prefix: credential_digest_prefix(&credential(&parts.headers)),
                client_address: parts
                    .extensions
                    .get::<ClientAddress>()
                    .and_then(|client| client.for_record()),
            },
        }
    }

    /// Records the decision about the request with the response that answers it.
    pub(super) fn finish<B>(
        &self,
        started: Started,
        seen: Observed,
        verdict: (Decision, DecisionReason),
        response: &Response<B>,
    ) {
        self.finish_with(
            started,
            seen,
            verdict,
            (
                response.status().as_u16(),
                announced_length(response.headers()),
            ),
        );
    }

    /// Records the decision about a message of a socket, which has no response of its own: `status`
    /// is the HTTP status that the decision stands for.
    pub(super) fn finish_decision(
        &self,
        started: Started,
        seen: Observed,
        verdict: (Decision, DecisionReason),
        status: u16,
    ) {
        self.finish_with(started, seen, verdict, (status, 0));
    }

    fn finish_with(
        &self,
        started: Started,
        seen: Observed,
        verdict: (Decision, DecisionReason),
        (status, bytes_out): (u16, u64),
    ) {
        let Started { at, request } = started;
        let Observed {
            route,
            subject,
            policy_version,
            trace,
            denied,
            audit_slot,
            ..
        } = seen;
        let latency_us = u64::try_from(at.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.recorder.record_with_slot(
            AccessFacts {
                decision_id: self.ids.generate(),
                occurred_at: self.clock.now(),
                request,
                route,
                verdict: VerdictFacts {
                    decision: verdict.0,
                    reason: verdict.1,
                    subject,
                    policy_version,
                    trace,
                    denied,
                    project_id: None,
                },
                response: ResponseFacts {
                    status,
                    bytes_out,
                    latency_us,
                },
            },
            audit_slot,
        );
    }
}

/// The text of the header `name`, when it is valid text.
fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// The length that the headers announce, zero when they announce none.
fn announced_length(headers: &HeaderMap) -> u64 {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
