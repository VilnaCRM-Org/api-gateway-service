use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use tower::ServiceExt as _;
use tracing::subscriber::with_default;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

use super::{CATALOGUE, Kind, Metrics, Plane, route_of};

const GATEWAY: [&str; 31] = [
    "gateway_residence_seconds",
    "gateway_decisions_total",
    "policy_applied_version",
    "policy_digest_info",
    "policy_derived_hash_info",
    "policy_proof_age_seconds",
    "policy_fresh",
    "policy_bootstrap_seconds",
    "token_memo_hit_ratio",
    "graphql_document_cache_hit_ratio",
    "streams_open",
    "graphql_subscriptions_open",
    "rate_limit_store_degraded",
    "rate_limit_store_latency_seconds",
    "access_log_audit_pending",
    "access_log_dropped_total",
    "upstream_rtt_seconds",
    "upstream_cross_zone_ratio",
    "gateway_docs_compressions_total",
    "gateway_docs_builds_total",
    "gateway_docs_bytes",
    "gateway_docs_unavailable_total",
    "proxy_header_refused_total",
    "tls_reload_failures_total",
    "iam_gateway_supergraph_file_writes_total",
    "iam_gateway_supergraph_info",
    "iam_gateway_federated_plan_cache_lookups_total",
    "iam_gateway_federated_plan_cache_evictions_total",
    "iam_gateway_federated_type_graph_lookups_total",
    "iam_gateway_federated_type_graph_builds_total",
    "iam_gateway_federated_requests_total",
];

const CONTROL: [&str; 9] = [
    "outbox_oldest_unpublished_seconds",
    "relay_published_offset",
    "user_events_consumer_lag_seconds",
    "user_events_dead_letters_total",
    "user_events_future_clamped_total",
    "revocation_propagation_seconds",
    "anti_entropy_repairs_total",
    "sync_fence_outcomes_total",
    "access_log_query_seconds",
];

fn names_of(plane: Plane) -> BTreeSet<&'static str> {
    CATALOGUE
        .iter()
        .filter(|spec| spec.plane == plane)
        .map(|spec| spec.name)
        .collect()
}

#[test]
fn the_catalogue_holds_every_metric_of_nfr_27() {
    assert_eq!(names_of(Plane::Gateway), BTreeSet::from(GATEWAY));
    assert_eq!(names_of(Plane::Control), BTreeSet::from(CONTROL));
    assert_eq!(CATALOGUE.len(), GATEWAY.len() + CONTROL.len());
}

#[test]
fn the_suffix_of_a_name_tells_its_kind() {
    for spec in &CATALOGUE {
        if spec.name.ends_with("_total") {
            assert_eq!(spec.kind, Kind::Counter, "{}", spec.name);
        }
        if spec.name.ends_with("_info") {
            assert_eq!(spec.kind, Kind::Info, "{}", spec.name);
        }
        if spec.kind == Kind::Histogram {
            assert!(spec.name.ends_with("_seconds"), "{}", spec.name);
        }
    }
}

#[test]
fn every_label_is_one_of_the_words_that_name_a_bounded_set() {
    let allowed = BTreeSet::from([
        "reason",
        "lane",
        "class",
        "outcome",
        "zone",
        "status",
        "kind",
        "digest",
        "derived_hash",
        "hash",
        "path",
    ]);
    let used: BTreeSet<&str> = CATALOGUE
        .iter()
        .flat_map(|spec| spec.labels.iter().copied())
        .collect();

    assert!(used.is_subset(&allowed), "{used:?}");
}

#[test]
fn a_counter_either_counts_events_or_names_the_field_of_its_amount() {
    for spec in CATALOGUE.iter().filter(|spec| spec.kind == Kind::Counter) {
        assert!(
            spec.value.is_none() || spec.value == Some("value"),
            "{}",
            spec.name
        );
    }
}

#[test]
fn a_plane_renders_only_its_own_metrics() {
    let metrics = Metrics::new();
    for (plane, own, other) in [
        (Plane::Gateway, GATEWAY.as_slice(), CONTROL.as_slice()),
        (Plane::Control, CONTROL.as_slice(), GATEWAY.as_slice()),
    ] {
        let text = metrics.render(plane);
        for name in own {
            assert!(
                text.contains(&format!("# TYPE {name} ")),
                "{name} is missing"
            );
        }
        for name in other {
            assert!(
                !text.contains(&format!("# TYPE {name} ")),
                "{name} is rendered"
            );
        }
    }
}

fn fed(metrics: &Arc<Metrics>, emit: impl FnOnce()) {
    with_default(Registry::default().with(metrics.layer()), emit);
}

#[test]
fn an_event_of_the_catalogue_reaches_the_text_whatever_its_target_and_level() {
    let metrics = Arc::new(Metrics::new());

    fed(&metrics, || {
        tracing::info!(target: "metrics", metric = "streams_open", streams = 2_u64);
        tracing::debug!(metric = "graphql_subscriptions_open", operations = 4_u64);
        tracing::trace!(target: "elsewhere", metric = "policy_applied_version", version = 9_i64);
    });

    let text = metrics.render(Plane::Gateway);
    assert!(text.contains("\nstreams_open 2\n"), "{text}");
    assert!(text.contains("\ngraphql_subscriptions_open 4\n"), "{text}");
    assert!(text.contains("\npolicy_applied_version 9\n"), "{text}");
}

#[test]
fn an_event_that_names_no_metric_of_the_catalogue_is_ignored() {
    let metrics = Arc::new(Metrics::new());
    let before = metrics.render(Plane::Gateway);

    fed(&metrics, || {
        tracing::info!(metric = "policy_fenced", cause = "gap");
        tracing::info!(metric = "not_a_metric", value = 1_u64);
        tracing::info!(streams = 5_u64, "an event without a metric field");
    });

    assert_eq!(metrics.render(Plane::Gateway), before);
    assert_eq!(
        metrics.render(Plane::Control),
        Metrics::new().render(Plane::Control)
    );
}

#[test]
fn an_event_of_the_other_plane_changes_only_the_text_of_that_plane() {
    let metrics = Arc::new(Metrics::new());

    fed(&metrics, || {
        tracing::info!(metric = "relay_published_offset", offset = 17_i64);
    });

    assert!(
        metrics
            .render(Plane::Control)
            .contains("\nrelay_published_offset 17\n")
    );
    assert!(
        !metrics
            .render(Plane::Gateway)
            .contains("relay_published_offset")
    );
}

#[test]
fn two_registries_do_not_share_series() {
    let one = Arc::new(Metrics::new());
    let two = Arc::new(Metrics::new());

    fed(&one, || {
        tracing::info!(metric = "streams_open", streams = 2_u64);
    });

    assert!(one.render(Plane::Gateway).contains("\nstreams_open 2\n"));
    assert!(!two.render(Plane::Gateway).contains("\nstreams_open 2\n"));
}

#[test]
fn the_registry_of_the_process_is_one() {
    assert!(Arc::ptr_eq(&Metrics::global(), &Metrics::global()));
}

async fn scrape(router: Router, method: Method) -> (StatusCode, Option<String>, String) {
    let request = Request::builder()
        .method(method)
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|value| value.to_str().unwrap().to_owned());
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        content_type,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

#[tokio::test]
async fn the_route_answers_the_text_of_its_plane() {
    let metrics = Arc::new(Metrics::new());
    fed(&metrics, || {
        tracing::info!(metric = "streams_open", streams = 3_u64);
    });
    let router = Router::new().route("/metrics", route_of(Arc::clone(&metrics), Plane::Gateway));

    let (status, content_type, body) = scrape(router, Method::GET).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        content_type.as_deref(),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    assert_eq!(body, metrics.render(Plane::Gateway));
    assert!(body.contains("\nstreams_open 3\n"));
}

#[tokio::test]
async fn the_route_of_the_control_plane_renders_the_control_metrics() {
    let router = Router::new().route(
        "/metrics",
        route_of(Arc::new(Metrics::new()), Plane::Control),
    );

    let (_status, _content_type, body) = scrape(router, Method::GET).await;

    assert!(body.contains("# TYPE outbox_oldest_unpublished_seconds gauge"));
    assert!(!body.contains("gateway_decisions_total"));
}

#[tokio::test]
async fn the_route_takes_get_only() {
    let router = Router::new().route(
        "/metrics",
        route_of(Arc::new(Metrics::new()), Plane::Gateway),
    );

    let (status, _content_type, _body) = scrape(router, Method::POST).await;

    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

/// Values that must never reach the text: a bearer token, a cookie, a GraphQL document, a concrete
/// path, a subject id and an address, each with the part of it that would give it away.
const HOSTILE: [(&str, &str); 6] = [
    (
        "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
        "eyJhbGci",
    ),
    ("session=abc123; Path=/; HttpOnly", "abc123"),
    ("{ users { id email } }", "users {"),
    ("/api/users/42/sessions", "/api/users"),
    ("3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a", "3d9b7c1e"),
    ("203.0.113.7", "203.0.113.7"),
];

#[test]
fn no_credential_cookie_document_path_subject_id_or_address_reaches_a_label() {
    let metrics = Arc::new(Metrics::new());

    for (hostile, _fragment) in HOSTILE {
        fed(&metrics, || {
            tracing::info!(
                metric = "gateway_decisions_total",
                reason = hostile,
                value = 1_u64
            );
            tracing::info!(metric = "policy_digest_info", digest = hostile);
            tracing::info!(metric = "policy_derived_hash_info", derived_hash = hostile);
            tracing::info!(metric = "policy_fresh", value = 0_u8, reason = hostile);
            tracing::info!(metric = "rate_limit_store_degraded", reason = hostile);
            tracing::info!(
                metric = "rate_limit_store_latency_seconds",
                seconds = 0.1_f64,
                outcome = hostile
            );
            tracing::info!(
                metric = "access_log_dropped_total",
                lane = hostile,
                class = hostile,
                value = 1_u64
            );
            tracing::info!(
                metric = "upstream_rtt_seconds",
                seconds = 0.1_f64,
                zone = hostile
            );
            tracing::info!(
                metric = "revocation_propagation_seconds",
                seconds = 0.1_f64,
                status = hostile
            );
            tracing::info!(metric = "sync_fence_outcomes_total", status = hostile);
            tracing::info!(
                metric = "access_log_query_seconds",
                seconds = 0.1_f64,
                kind = hostile,
                outcome = hostile
            );
        });
    }

    let text = format!(
        "{}{}",
        metrics.render(Plane::Gateway),
        metrics.render(Plane::Control)
    );
    for (_hostile, fragment) in HOSTILE {
        assert!(!text.contains(fragment), "{fragment} reached\n{text}");
    }
    assert!(text.contains("{reason=\"invalid\"}"), "{text}");
}

#[test]
fn the_rendered_label_names_are_the_words_of_the_catalogue_only() {
    let metrics = Arc::new(Metrics::new());
    fed(&metrics, || {
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "allowed",
            value = 1_u64,
            subject_id = "someone",
            path = "/somewhere",
            client_ip = "203.0.113.7"
        );
    });

    let text = metrics.render(Plane::Gateway);

    for name in ["subject_id", "client_ip", "someone", "somewhere"] {
        assert!(!text.contains(name), "{name} reached\n{text}");
    }
    let decisions: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("gateway_decisions_total"))
        .collect();
    assert_eq!(decisions, ["gateway_decisions_total{reason=\"allowed\"} 1"]);
}

#[test]
fn an_event_whose_metric_field_is_no_text_is_ignored() {
    let metrics = Arc::new(Metrics::new());
    let before = metrics.render(Plane::Gateway);

    fed(&metrics, || {
        tracing::info!(metric = 5_u64, streams = 3_u64);
    });

    assert_eq!(metrics.render(Plane::Gateway), before);
}

#[test]
fn the_default_registry_is_an_empty_one() {
    for plane in [Plane::Gateway, Plane::Control] {
        assert_eq!(
            Metrics::default().render(plane),
            Metrics::new().render(plane)
        );
    }
}

#[test]
fn the_clamp_of_a_future_user_event_reaches_the_control_text() {
    let metrics = Arc::new(Metrics::new());

    fed(&metrics, || {
        tracing::warn!(
            metric = "user_events_future_clamped_total",
            "a user event claims a time beyond the tolerance"
        );
    });

    let text = metrics.render(Plane::Control);
    assert!(
        text.contains("\nuser_events_future_clamped_total 1\n"),
        "{text}"
    );
}

#[test]
fn an_event_folded_while_the_buffers_of_its_thread_are_in_use_gets_fresh_ones() {
    let runs = std::cell::Cell::new(0_u32);

    super::with_scratch(|outer| {
        outer.key.push_str("busy");
        super::with_scratch(|inner| {
            assert_eq!(inner.key, "");
            runs.set(runs.get() + 1);
        });
        runs.set(runs.get() + 1);
    });

    assert_eq!(runs.get(), 2);
}

#[test]
fn every_metric_of_the_catalogue_is_found_by_its_name() {
    let metrics = Metrics::new();

    for (index, spec) in CATALOGUE.iter().enumerate() {
        assert_eq!(metrics.by_name.get(spec.name), Some(&index));
    }
    assert_eq!(metrics.by_name.len(), CATALOGUE.len());
}

#[test]
fn the_same_work_runs_on_the_buffers_of_its_thread_or_on_fresh_ones() {
    fn note(scratch: &mut super::Scratch) {
        scratch.key.push('x');
    }

    super::with_scratch(note);
    super::with_scratch(note);
    super::with_scratch(|outer| {
        super::with_scratch(note);
        assert_eq!(outer.key, "xx");
    });
}
