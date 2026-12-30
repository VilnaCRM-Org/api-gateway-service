//! The metrics of NFR-27: their names, kinds, the event field that carries each reading and the
//! labels each one may carry.
//!
//! The catalogue is the whole contract between the `tracing` events of the earlier stories and the
//! exposition: an event whose `metric` field names no entry is ignored, and a field that is not a
//! label of its entry never reaches the rendered text.

/// The process that exposes a metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    /// The data plane (`service gateway`), on its probe listener.
    Gateway,
    /// The control plane (`service serve`, `iam-control`).
    Control,
}

/// What a metric measures and how its events fold into a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A total that only grows: each event adds its amount, or one.
    Counter,
    /// The last reading.
    Gauge,
    /// The distribution of a duration in seconds.
    Histogram,
    /// A constant `1` whose labels carry the information; only the latest label set is kept.
    Info,
}

/// One metric.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    /// The name in the exposition and in the `metric` field of the events.
    pub name: &'static str,
    /// The `# HELP` text.
    pub help: &'static str,
    /// The process that exposes it.
    pub plane: Plane,
    /// How the events fold.
    pub kind: Kind,
    /// The event field that holds the reading; a counter without one counts one per event.
    pub value: Option<&'static str>,
    /// The event fields that become labels, in the order they are rendered.
    pub labels: &'static [&'static str],
    /// A gauge whose labels describe its current state keeps only the series of the latest event.
    pub latest_only: bool,
}

const fn counter(
    name: &'static str,
    help: &'static str,
    plane: Plane,
    value: Option<&'static str>,
    labels: &'static [&'static str],
) -> Spec {
    Spec {
        name,
        help,
        plane,
        kind: Kind::Counter,
        value,
        labels,
        latest_only: false,
    }
}

const fn gauge(name: &'static str, help: &'static str, plane: Plane, value: &'static str) -> Spec {
    Spec {
        name,
        help,
        plane,
        kind: Kind::Gauge,
        value: Some(value),
        labels: &[],
        latest_only: false,
    }
}

const fn histogram(
    name: &'static str,
    help: &'static str,
    plane: Plane,
    labels: &'static [&'static str],
) -> Spec {
    Spec {
        name,
        help,
        plane,
        kind: Kind::Histogram,
        value: Some("seconds"),
        labels,
        latest_only: false,
    }
}

const fn info(
    name: &'static str,
    help: &'static str,
    plane: Plane,
    label: &'static [&'static str],
) -> Spec {
    Spec {
        name,
        help,
        plane,
        kind: Kind::Info,
        value: None,
        labels: label,
        latest_only: true,
    }
}

/// A gauge whose reading comes with the reason for it.
const fn state(
    name: &'static str,
    help: &'static str,
    plane: Plane,
    labels: &'static [&'static str],
) -> Spec {
    Spec {
        name,
        help,
        plane,
        kind: Kind::Gauge,
        value: Some("value"),
        labels,
        latest_only: true,
    }
}

/// The upper bounds, in seconds, of every duration histogram.
pub const BUCKETS: [f64; 17] = [
    0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
    60.0, 300.0,
];

/// Every metric: 29 of the gateway and 9 of the control plane.
///
/// Those of NFR-27, the counters and the size of the prebuilt merged `OpenAPI` documents (FR-27 of
/// issue #27), the supergraph file of the router sidecar, the federated plan cache and the type
/// graph cache (Stories 3.9 and 8.1 of issue #27, NFR-18).
pub static CATALOGUE: [Spec; 40] = [
    histogram(
        "gateway_residence_seconds",
        "Time a request spends in the gateway itself: accept to upstream write, plus upstream first byte to last client byte.",
        Plane::Gateway,
        &[],
    ),
    counter(
        "gateway_decisions_total",
        "Access decisions of the gateway, by reason.",
        Plane::Gateway,
        Some("value"),
        &["reason"],
    ),
    gauge(
        "policy_applied_version",
        "The policy version of the published snapshot.",
        Plane::Gateway,
        "version",
    ),
    info(
        "policy_digest_info",
        "The digest of the published policy snapshot.",
        Plane::Gateway,
        &["digest"],
    ),
    info(
        "policy_derived_hash_info",
        "The hash of the derived structures of the published policy snapshot.",
        Plane::Gateway,
        &["derived_hash"],
    ),
    gauge(
        "policy_proof_age_seconds",
        "Age of the freshness proof of the pod.",
        Plane::Gateway,
        "seconds",
    ),
    state(
        "policy_fresh",
        "1 while the pod is fresh, 0 with the reason it is stale.",
        Plane::Gateway,
        &["reason"],
    ),
    gauge(
        "policy_bootstrap_seconds",
        "How long the last bootstrap of the policy took.",
        Plane::Gateway,
        "seconds",
    ),
    gauge(
        "token_memo_hit_ratio",
        "Share of token resolutions served from the memo.",
        Plane::Gateway,
        "value",
    ),
    gauge(
        "graphql_document_cache_hit_ratio",
        "Share of GraphQL document lookups served from the cache.",
        Plane::Gateway,
        "value",
    ),
    gauge(
        "streams_open",
        "Open WebSocket and SSE streams.",
        Plane::Gateway,
        "streams",
    ),
    gauge(
        "graphql_subscriptions_open",
        "Open GraphQL subscription operations.",
        Plane::Gateway,
        "operations",
    ),
    counter(
        "rate_limit_store_degraded",
        "Requests decided by the local limiter because the shared store is degraded, by reason.",
        Plane::Gateway,
        None,
        &["reason"],
    ),
    histogram(
        "rate_limit_store_latency_seconds",
        "Latency of the calls to the rate limit store, by outcome.",
        Plane::Gateway,
        &["outcome"],
    ),
    gauge(
        "access_log_audit_pending",
        "Audit entries that wait for the log store.",
        Plane::Gateway,
        "value",
    ),
    counter(
        "access_log_dropped_total",
        "Access log records that were dropped, by lane and class.",
        Plane::Gateway,
        Some("value"),
        &["lane", "class"],
    ),
    histogram(
        "upstream_rtt_seconds",
        "Time from the upstream write to the response headers, by zone of the endpoint.",
        Plane::Gateway,
        &["zone"],
    ),
    gauge(
        "upstream_cross_zone_ratio",
        "Share of upstream attempts that crossed a zone boundary.",
        Plane::Gateway,
        "value",
    ),
    counter(
        "gateway_docs_compressions_total",
        "Encodings of merged OpenAPI documents compressed by the prebuild; a request compresses none.",
        Plane::Gateway,
        None,
        &[],
    ),
    counter(
        "gateway_docs_builds_total",
        "Builds of the prebuilt merged OpenAPI documents of the docs hosts, one per change of the published documents or the route table.",
        Plane::Gateway,
        None,
        &[],
    ),
    gauge(
        "gateway_docs_bytes",
        "Bytes of the prebuilt merged OpenAPI documents of the docs hosts, with their gzip and br encodings.",
        Plane::Gateway,
        "bytes",
    ),
    counter(
        "gateway_docs_unavailable_total",
        "Builds of a merged OpenAPI document that left it not served because it is above the size cap; the log line names the host.",
        Plane::Gateway,
        None,
        &[],
    ),
    counter(
        "proxy_header_refused_total",
        "Client addresses named by a peer of the public listener, in the client-address header or in a Proxy Protocol header, that the gateway refused, by reason.",
        Plane::Gateway,
        None,
        &["reason"],
    ),
    counter(
        "tls_reload_failures_total",
        "Certificate pairs of the public listener that could not be read or did not match, so that the previous pair stays in use.",
        Plane::Gateway,
        None,
        &[],
    ),
    counter(
        "iam_gateway_supergraph_file_writes_total",
        "Writes of the supergraph file of the router sidecar, by outcome.",
        Plane::Gateway,
        None,
        &["outcome"],
    ),
    info(
        "iam_gateway_supergraph_info",
        "The hash of the supergraph the gateway wrote to the file of its router sidecar.",
        Plane::Gateway,
        &["hash"],
    ),
    counter(
        "iam_gateway_federated_plan_cache_lookups_total",
        "Lookups of the cache of federated authorization plans, by outcome.",
        Plane::Gateway,
        None,
        &["outcome"],
    ),
    counter(
        "iam_gateway_federated_plan_cache_evictions_total",
        "Federated authorization plans dropped because the cache was at its capacity.",
        Plane::Gateway,
        None,
        &[],
    ),
    counter(
        "iam_gateway_federated_type_graph_lookups_total",
        "Lookups of the cache of federated type graphs, by outcome: hit when the graph was built, miss when the lookup built it or waited for the build.",
        Plane::Gateway,
        None,
        &["outcome"],
    ),
    counter(
        "iam_gateway_federated_type_graph_builds_total",
        "Parses of a supergraph into a federated type graph, by outcome: built or unreadable.",
        Plane::Gateway,
        None,
        &["outcome"],
    ),
    counter(
        "iam_gateway_federated_requests_total",
        "Forwarded requests of the federated routes, by the path they took: router or bypass.",
        Plane::Gateway,
        None,
        &["path"],
    ),
    gauge(
        "outbox_oldest_unpublished_seconds",
        "Age of the oldest outbox row that is not published yet.",
        Plane::Control,
        "seconds",
    ),
    gauge(
        "relay_published_offset",
        "The highest offset the outbox relay published.",
        Plane::Control,
        "offset",
    ),
    histogram(
        "user_events_consumer_lag_seconds",
        "How long ago the User service says an applied event happened.",
        Plane::Control,
        &[],
    ),
    counter(
        "user_events_dead_letters_total",
        "User service events that could not be decoded, or that the handler refused for good, and were skipped.",
        Plane::Control,
        None,
        &[],
    ),
    counter(
        "user_events_future_clamped_total",
        "User service revocations whose occurredAt lay beyond the tolerance and was clamped.",
        Plane::Control,
        None,
        &[],
    ),
    histogram(
        "revocation_propagation_seconds",
        "Time from the commit of a revocation to its propagation to the gateways, by status.",
        Plane::Control,
        &["status"],
    ),
    counter(
        "anti_entropy_repairs_total",
        "Records the anti-entropy task published again, and its alerts.",
        Plane::Control,
        None,
        &[],
    ),
    counter(
        "sync_fence_outcomes_total",
        "Outcomes of the synchronous propagation fence, by status.",
        Plane::Control,
        None,
        &["status"],
    ),
    histogram(
        "access_log_query_seconds",
        "Duration of the queries of the access log store, by kind and outcome.",
        Plane::Control,
        &["kind", "outcome"],
    ),
];

#[cfg(test)]
mod tests;
