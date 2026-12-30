//! The metrics of Story 16.2 (NFR-27): every metric event reaches the Prometheus text with its
//! labels, the probe listener of the gateway serves them, and `iam-control` serves `/metrics` beside
//! its request ids, JSON log and spans. The metrics of proxied requests are proven in
//! `gateway_pipeline::proxy`, through the whole pipeline.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt as _;
use serde_json::Value;
use service::bootstrap::gateway::metrics::{CATALOGUE, Metrics, Plane};
use service::bootstrap::gateway::probe;
use sqlx::PgPool;
use test_support::log::LogRecorder;
use tower::ServiceExt as _;
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use crate::support::{Scratch, database_url, serve, stack_with};

const REQUEST_ID: &str = "0190f2a8-7b3c-4d4e-8f10-1234567890ab";
const TEXT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Hands every event to the log recorder of the tests, as the recorder would see it alone.
struct Recording(LogRecorder);

impl<S> Layer<S> for Recording
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        self.0.event(event);
    }
}

/// One event of each metric, with the fields its emitter writes.
fn emit_every_metric() {
    tracing::debug!(target: "metrics", metric = "gateway_residence_seconds", seconds = 0.002_f64);
    tracing::info!(target: "metrics", metric = "gateway_decisions_total", reason = "allowed", value = 1_u64);
    tracing::info!(
        metric = "policy_applied_version",
        version = 12_i64,
        "policy snapshot published"
    );
    tracing::info!(metric = "policy_digest_info", digest = %"00112233445566778899aabbccddeeff", "policy snapshot digest");
    tracing::info!(metric = "policy_derived_hash_info", derived_hash = %"ffeeddccbbaa99887766554433221100", "policy snapshot derived hash");
    tracing::info!(
        metric = "policy_proof_age_seconds",
        seconds = 0.4_f64,
        "age of the freshness proof"
    );
    tracing::info!(
        metric = "policy_fresh",
        value = 1_u8,
        reason = "fresh",
        "freshness of the pod"
    );
    tracing::info!(
        metric = "policy_bootstrap_seconds",
        seconds = 3.5_f64,
        "gateway bootstrap finished"
    );
    tracing::debug!(target: "metrics", metric = "token_memo_hit_ratio", value = 0.5_f64);
    tracing::info!(target: "metrics", metric = "graphql_document_cache_hit_ratio", value = 0.25_f64);
    tracing::info!(metric = "streams_open", streams = 4_usize, "open streams");
    tracing::info!(
        metric = "graphql_subscriptions_open",
        operations = 2_usize,
        "open GraphQL subscription operations"
    );
    tracing::warn!(
        metric = "rate_limit_store_degraded",
        reason = "store_error",
        "the rate limit store is degraded"
    );
    tracing::info!(
        metric = "rate_limit_store_latency_seconds",
        seconds = 0.003_f64,
        outcome = "ok",
        "latency of a call"
    );
    tracing::info!(target: "metrics", metric = "access_log_audit_pending", value = 6_u64);
    tracing::warn!(target: "metrics", metric = "access_log_dropped_total", lane = "audit", class = "error", value = 1_u64);
    tracing::debug!(target: "metrics", metric = "upstream_rtt_seconds", seconds = 0.01_f64, zone = "zone-a");
    tracing::debug!(target: "metrics", metric = "upstream_cross_zone_ratio", value = 0.5_f64);
    tracing::debug!(
        metric = "gateway_docs_compressions_total",
        "an encoding was compressed"
    );
    tracing::info!(
        metric = "gateway_docs_builds_total",
        "the documents were built"
    );
    tracing::info!(
        metric = "gateway_docs_bytes",
        bytes = 2048_usize,
        "the documents weigh"
    );
    tracing::error!(
        metric = "gateway_docs_unavailable_total",
        host = "docs.example.com",
        "above the cap"
    );
    tracing::debug!(
        metric = "proxy_header_refused_total",
        reason = "untrusted_peer",
        "refused"
    );
    tracing::error!(metric = "tls_reload_failures_total", "not reloaded");
    tracing::info!(
        metric = "iam_gateway_supergraph_file_writes_total",
        outcome = "written",
        "the supergraph file was written"
    );
    tracing::info!(
        metric = "iam_gateway_supergraph_info",
        hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "the supergraph file holds this supergraph"
    );
    tracing::info!(target: "metrics", metric = "iam_gateway_federated_plan_cache_lookups_total", outcome = "hit");
    tracing::info!(target: "metrics", metric = "iam_gateway_federated_plan_cache_evictions_total");
    tracing::info!(target: "metrics", metric = "iam_gateway_federated_type_graph_lookups_total", outcome = "miss");
    tracing::info!(target: "metrics", metric = "iam_gateway_federated_type_graph_builds_total", outcome = "built");
    tracing::info!(target: "metrics", metric = "iam_gateway_federated_requests_total", path = "bypass");
    tracing::debug!(target: "metrics", metric = "outbox_oldest_unpublished_seconds", seconds = 1.5_f64);
    tracing::debug!(target: "metrics", metric = "relay_published_offset", offset = 41_i64);
    tracing::info!(
        metric = "user_events_consumer_lag_seconds",
        seconds = 0.3_f64,
        "user event applied"
    );
    tracing::error!(
        metric = "user_events_dead_letters_total",
        topic = "user.events.v1",
        partition = 0_i32,
        offset = 9_i64,
        reason = "malformed",
        "a user event could not be decoded"
    );
    tracing::warn!(
        metric = "user_events_future_clamped_total",
        "a user event claims a time beyond the tolerance"
    );
    tracing::info!(
        metric = "revocation_propagation_seconds",
        seconds = 0.2_f64,
        status = "complete",
        policy_version = 5_i64,
        "propagated"
    );
    tracing::warn!(
        key = "role/1",
        metric = "anti_entropy_repairs_total",
        "a lost or stale record is published again"
    );
    tracing::info!(
        metric = "sync_fence_outcomes_total",
        status = "complete",
        pods_acknowledged = 3_u64,
        pods_timed_out = 0_u64,
        "sync-fence outcome"
    );
    tracing::info!(
        metric = "access_log_query_seconds",
        seconds = 0.05_f64,
        kind = "search",
        outcome = "ok",
        "duration of a query"
    );
}

/// The line of the text that each metric must hold after [`emit_every_metric`].
const EXPECTED: [&str; 40] = [
    "gateway_residence_seconds_count 1",
    "gateway_decisions_total{reason=\"allowed\"} 1",
    "policy_applied_version 12",
    "policy_digest_info{digest=\"00112233445566778899aabbccddeeff\"} 1",
    "policy_derived_hash_info{derived_hash=\"ffeeddccbbaa99887766554433221100\"} 1",
    "policy_proof_age_seconds 0.4",
    "policy_fresh{reason=\"fresh\"} 1",
    "policy_bootstrap_seconds 3.5",
    "token_memo_hit_ratio 0.5",
    "graphql_document_cache_hit_ratio 0.25",
    "streams_open 4",
    "graphql_subscriptions_open 2",
    "rate_limit_store_degraded{reason=\"store_error\"} 1",
    "rate_limit_store_latency_seconds_count{outcome=\"ok\"} 1",
    "access_log_audit_pending 6",
    "access_log_dropped_total{lane=\"audit\",class=\"error\"} 1",
    "upstream_rtt_seconds_count{zone=\"zone-a\"} 1",
    "upstream_cross_zone_ratio 0.5",
    "gateway_docs_compressions_total 1",
    "gateway_docs_builds_total 1",
    "gateway_docs_bytes 2048",
    "gateway_docs_unavailable_total 1",
    "proxy_header_refused_total{reason=\"untrusted_peer\"} 1",
    "tls_reload_failures_total 1",
    "iam_gateway_supergraph_file_writes_total{outcome=\"written\"} 1",
    "iam_gateway_supergraph_info{hash=\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"} 1",
    "iam_gateway_federated_plan_cache_lookups_total{outcome=\"hit\"} 1",
    "iam_gateway_federated_plan_cache_evictions_total 1",
    "iam_gateway_federated_type_graph_lookups_total{outcome=\"miss\"} 1",
    "iam_gateway_federated_type_graph_builds_total{outcome=\"built\"} 1",
    "iam_gateway_federated_requests_total{path=\"bypass\"} 1",
    "outbox_oldest_unpublished_seconds 1.5",
    "relay_published_offset 41",
    "user_events_consumer_lag_seconds_count 1",
    "user_events_dead_letters_total 1",
    "user_events_future_clamped_total 1",
    "revocation_propagation_seconds_count{status=\"complete\"} 1",
    "anti_entropy_repairs_total 1",
    "sync_fence_outcomes_total{status=\"complete\"} 1",
    "access_log_query_seconds_count{kind=\"search\",outcome=\"ok\"} 1",
];

#[test]
fn every_metric_event_recorded_by_the_log_recorder_reaches_the_text_with_its_labels() {
    let metrics = Arc::new(Metrics::new());
    let recorder = LogRecorder::default();
    let subscriber = Registry::default()
        .with(Recording(recorder.clone()))
        .with(metrics.layer());

    tracing::subscriber::with_default(subscriber, emit_every_metric);

    let seen = recorder
        .lines()
        .iter()
        .filter(|line| line.field("metric").is_some())
        .count();
    assert_eq!(seen, CATALOGUE.len(), "the recorder saw every event");
    let text = format!(
        "{}{}",
        metrics.render(Plane::Gateway),
        metrics.render(Plane::Control)
    );
    for expected in EXPECTED {
        assert!(
            text.lines().any(|line| line == expected),
            "{expected} is missing from\n{text}"
        );
    }
    assert_eq!(EXPECTED.len(), CATALOGUE.len());
}

async fn scrape(router: Router) -> String {
    let request = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], TEXT_TYPE);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
async fn the_probe_listener_without_the_probes_of_the_pod_serves_the_metrics_too() {
    let text = scrape(probe::router()).await;

    assert!(text.contains("# TYPE gateway_residence_seconds histogram"));
    assert!(text.contains("# TYPE upstream_cross_zone_ratio gauge"));
}

fn as_pairs<'a>(owned: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    owned
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_iam_request_keeps_its_request_id_json_log_and_span_beside_the_metrics_route(
    pool: PgPool,
) {
    let scratch = Scratch::new();
    let url = database_url(&pool).await;
    let owned = stack_with(&url);
    let server = serve(&scratch, &as_pairs(&owned));
    let headers = [
        ("x-request-id", REQUEST_ID),
        ("content-type", "application/json"),
    ];

    let iam = server.request("POST", "/api/roles", &headers, "{}");
    let scraped = server.request("GET", "/metrics", &headers, "");
    let finished = server.terminate();

    assert_eq!(iam.status, 401, "{}", iam.body);
    assert!(
        iam.head
            .contains("x-request-id: 0190f2a8-7b3c-4d4e-8f10-1234567890ab"),
        "{}",
        iam.head
    );
    assert_eq!(scraped.status, 200);
    assert!(
        scraped.head.contains(&format!("content-type: {TEXT_TYPE}")),
        "{}",
        scraped.head
    );
    assert!(
        scraped
            .body
            .contains("# TYPE outbox_oldest_unpublished_seconds gauge")
    );
    assert!(
        scraped
            .body
            .contains("# TYPE sync_fence_outcomes_total counter")
    );
    assert!(!scraped.body.contains("gateway_residence_seconds"));
    assert_eq!(finished.code, Some(0));
    let completed: Vec<&Value> = finished
        .lines
        .iter()
        .filter(|line| line["message"] == "request completed")
        .collect();
    assert_eq!(completed.len(), 2);
    assert!(
        completed
            .iter()
            .all(|line| line["span"]["request_id"] == REQUEST_ID && line["level"] == "INFO"),
        "{completed:?}"
    );
    assert_eq!(completed[0]["http.response.status_code"], 401);
    assert_eq!(completed[1]["http.response.status_code"], 200);
}
