use std::sync::Arc;

use tracing::subscriber::with_default;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use super::{Cell, Collected, Family, Histogram, MAX_SERIES, Reading};
use crate::bootstrap::gateway::metrics::catalogue::{CATALOGUE, Spec};

fn spec_of(name: &str) -> &'static Spec {
    CATALOGUE.iter().find(|spec| spec.name == name).unwrap()
}

/// A layer that folds every event into one family.
struct Feed(Arc<Family>);

impl<S> Layer<S> for Feed
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut collected = Collected::default();
        event.record(&mut collected);
        self.0.record(&collected);
    }
}

/// The text of the family `name` after `emit` sent its events.
fn rendered(name: &str, emit: impl FnOnce()) -> String {
    let family = Arc::new(Family::new(spec_of(name)));
    with_default(Registry::default().with(Feed(Arc::clone(&family))), emit);
    let mut out = String::new();
    family.render(&mut out);
    out
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

#[test]
fn a_counter_adds_the_amount_of_each_event_to_the_series_of_its_labels() {
    let text = rendered("gateway_decisions_total", || {
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "allowed",
            value = 1_u64
        );
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "denied",
            value = 1_u64
        );
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "allowed",
            value = 2_u64
        );
    });

    assert_eq!(
        lines(&text),
        [
            "# HELP gateway_decisions_total Access decisions of the gateway, by reason.",
            "# TYPE gateway_decisions_total counter",
            "gateway_decisions_total{reason=\"allowed\"} 3",
            "gateway_decisions_total{reason=\"denied\"} 1",
        ]
    );
}

#[test]
fn a_counter_without_a_value_field_counts_one_per_event() {
    let text = rendered("sync_fence_outcomes_total", || {
        tracing::info!(
            metric = "sync_fence_outcomes_total",
            status = "complete",
            pods_timed_out = 0_u64
        );
        tracing::info!(
            metric = "sync_fence_outcomes_total",
            status = "complete",
            pods_timed_out = 2_u64
        );
    });

    assert!(text.contains("sync_fence_outcomes_total{status=\"complete\"} 2\n"));
}

#[test]
fn a_counter_does_not_take_a_negative_or_a_missing_amount() {
    let text = rendered("gateway_decisions_total", || {
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "allowed",
            value = -1_i64
        );
        tracing::info!(metric = "gateway_decisions_total", reason = "allowed");
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "allowed",
            value = 0.5_f64
        );
    });

    assert_eq!(lines(&text).len(), 2, "no sample: {text}");
}

#[test]
fn a_counter_without_labels_is_zero_before_its_first_event() {
    let text = rendered("user_events_dead_letters_total", || {});

    assert!(
        text.ends_with("user_events_dead_letters_total 0\n"),
        "{text}"
    );
}

#[test]
fn a_counter_with_labels_has_no_sample_before_its_first_event() {
    let text = rendered("sync_fence_outcomes_total", || {});

    assert_eq!(lines(&text).len(), 2, "{text}");
}

#[test]
fn a_gauge_holds_the_last_reading() {
    let text = rendered("streams_open", || {
        tracing::info!(metric = "streams_open", streams = 3_u64, "open streams");
        tracing::info!(metric = "streams_open", streams = 5_u64, "open streams");
    });

    assert_eq!(
        lines(&text),
        [
            "# HELP streams_open Open WebSocket and SSE streams.",
            "# TYPE streams_open gauge",
            "streams_open 5",
        ]
    );
}

#[test]
fn a_gauge_renders_a_signed_and_a_real_reading() {
    let version = rendered("policy_applied_version", || {
        tracing::info!(metric = "policy_applied_version", version = 42_i64);
    });
    let ratio = rendered("token_memo_hit_ratio", || {
        tracing::debug!(metric = "token_memo_hit_ratio", value = 0.75_f64);
    });

    assert!(version.ends_with("policy_applied_version 42\n"));
    assert!(ratio.ends_with("token_memo_hit_ratio 0.75\n"));
}

#[test]
fn a_gauge_has_no_sample_before_its_first_event() {
    let text = rendered("streams_open", || {});

    assert_eq!(lines(&text).len(), 2, "{text}");
}

#[test]
fn a_gauge_without_its_reading_changes_nothing() {
    let text = rendered("streams_open", || {
        tracing::info!(metric = "streams_open", streams = 3_u64);
        tracing::info!(metric = "streams_open", operations = 9_u64);
    });

    assert!(text.ends_with("streams_open 3\n"), "{text}");
}

#[test]
fn a_state_gauge_keeps_only_the_series_of_its_latest_event() {
    let text = rendered("policy_fresh", || {
        tracing::info!(metric = "policy_fresh", value = 1_u8, reason = "fresh");
        tracing::info!(
            metric = "policy_fresh",
            value = 0_u8,
            reason = "proof_expired"
        );
    });

    assert!(
        text.ends_with("policy_fresh{reason=\"proof_expired\"} 0\n"),
        "{text}"
    );
    assert!(!text.contains("reason=\"fresh\""), "{text}");
}

#[test]
fn an_info_metric_is_one_and_keeps_only_the_latest_labels() {
    let text = rendered("policy_digest_info", || {
        tracing::info!(metric = "policy_digest_info", digest = %"aaaa", "policy snapshot digest");
        tracing::info!(metric = "policy_digest_info", digest = %"bbbb", "policy snapshot digest");
    });

    assert!(
        text.ends_with("policy_digest_info{digest=\"bbbb\"} 1\n"),
        "{text}"
    );
    assert!(!text.contains("aaaa"), "{text}");
}

#[test]
fn a_histogram_counts_each_observation_in_every_bucket_that_holds_it() {
    let text = rendered("upstream_rtt_seconds", || {
        tracing::debug!(
            metric = "upstream_rtt_seconds",
            zone = "zone-a",
            seconds = 0.0625_f64
        );
        tracing::debug!(
            metric = "upstream_rtt_seconds",
            zone = "zone-a",
            seconds = 0.5_f64
        );
    });

    for expected in [
        "# TYPE upstream_rtt_seconds histogram",
        "upstream_rtt_seconds_bucket{zone=\"zone-a\",le=\"0.05\"} 0",
        "upstream_rtt_seconds_bucket{zone=\"zone-a\",le=\"0.1\"} 1",
        "upstream_rtt_seconds_bucket{zone=\"zone-a\",le=\"0.25\"} 1",
        "upstream_rtt_seconds_bucket{zone=\"zone-a\",le=\"0.5\"} 2",
        "upstream_rtt_seconds_bucket{zone=\"zone-a\",le=\"300\"} 2",
        "upstream_rtt_seconds_bucket{zone=\"zone-a\",le=\"+Inf\"} 2",
        "upstream_rtt_seconds_sum{zone=\"zone-a\"} 0.5625",
        "upstream_rtt_seconds_count{zone=\"zone-a\"} 2",
    ] {
        assert!(
            lines(&text).contains(&expected),
            "{expected} is missing from\n{text}"
        );
    }
}

#[test]
fn a_histogram_without_labels_is_zero_before_its_first_event() {
    let text = rendered("gateway_residence_seconds", || {});

    assert!(
        lines(&text).contains(&"gateway_residence_seconds_bucket{le=\"+Inf\"} 0"),
        "{text}"
    );
    assert!(
        lines(&text).contains(&"gateway_residence_seconds_count 0"),
        "{text}"
    );
    assert!(
        lines(&text).contains(&"gateway_residence_seconds_sum 0"),
        "{text}"
    );
}

#[test]
fn a_histogram_with_labels_has_no_sample_before_its_first_event() {
    let text = rendered("upstream_rtt_seconds", || {});

    assert_eq!(lines(&text).len(), 2, "{text}");
}

#[test]
fn a_histogram_does_not_take_a_reading_that_is_no_duration() {
    let text = rendered("gateway_residence_seconds", || {
        tracing::debug!(metric = "gateway_residence_seconds", seconds = u64::MAX);
        tracing::debug!(metric = "gateway_residence_seconds", milliseconds = 4_u64);
    });

    assert!(
        lines(&text).contains(&"gateway_residence_seconds_count 0"),
        "{text}"
    );
}

#[test]
fn a_label_value_that_is_not_a_short_word_is_rendered_as_invalid() {
    let text = rendered("gateway_decisions_total", || {
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "/api/users/3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a",
            value = 1_u64
        );
    });

    assert!(
        text.ends_with("gateway_decisions_total{reason=\"invalid\"} 1\n"),
        "{text}"
    );
}

#[test]
fn a_label_the_event_does_not_carry_is_unknown() {
    let text = rendered("gateway_decisions_total", || {
        tracing::info!(metric = "gateway_decisions_total", value = 1_u64);
    });

    assert!(
        text.ends_with("gateway_decisions_total{reason=\"unknown\"} 1\n"),
        "{text}"
    );
}

#[test]
fn a_field_that_is_not_a_label_never_reaches_the_text() {
    let text = rendered("gateway_decisions_total", || {
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "allowed",
            value = 1_u64,
            subject = "3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a",
            client_ip = "10.0.0.7",
            cookie = "session=abc"
        );
    });

    for (index, secret) in ["3d9b7c1e", "10.0.0.7", "session=abc"].iter().enumerate() {
        assert!(
            !text.contains(secret),
            "forbidden value {index} leaked into the metrics text"
        );
    }
}

#[test]
fn a_metric_keeps_at_most_max_series_label_sets() {
    let text = rendered("gateway_decisions_total", || {
        for index in 0..MAX_SERIES + 10 {
            let reason = format!("reason-{index}");
            tracing::info!(
                metric = "gateway_decisions_total",
                reason = reason.as_str(),
                value = 1_u64
            );
        }
        tracing::info!(
            metric = "gateway_decisions_total",
            reason = "reason-0",
            value = 1_u64
        );
    });

    let samples = text
        .lines()
        .filter(|line| line.starts_with("gateway_decisions_total{"))
        .count();
    assert_eq!(samples, MAX_SERIES);
    assert!(
        text.contains("{reason=\"reason-0\"} 2\n"),
        "a known series still counts"
    );
}

#[test]
fn a_cell_that_is_no_counter_totals_zero_and_one_that_is_no_histogram_has_none() {
    let cells = [
        Cell::Count(7),
        Cell::Reading(Reading::Unsigned(3)),
        Cell::Seconds(Histogram::empty()),
        Cell::Info,
    ];

    let totals: Vec<u64> = cells.iter().map(Cell::total).collect();
    let histograms: Vec<bool> = cells
        .iter()
        .map(|cell| cell.histogram().is_some())
        .collect();

    assert_eq!(totals, [7, 0, 0, 0]);
    assert_eq!(histograms, [false, false, true, false]);
}
