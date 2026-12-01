use std::sync::Arc;

use tracing::subscriber::with_default;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use super::{Cell, CellReading, Collected, Family, HistogramReading, MAX_SERIES, Reading, Update};
use crate::bootstrap::gateway::metrics::catalogue::{BUCKETS, CATALOGUE, Spec};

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
        self.0.record(&collected, &mut String::new());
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
fn a_cell_takes_only_the_updates_of_its_kind() {
    let cells = [
        Cell::starting(Update::Add(7)),
        Cell::starting(Update::Set(Reading::Unsigned(3))),
        Cell::starting(Update::Observe(0.5)),
        Cell::starting(Update::Mark),
    ];
    let foreign = [
        Update::Set(Reading::Unsigned(9)),
        Update::Observe(1.0),
        Update::Add(1),
        Update::Add(1),
    ];

    for (cell, update) in cells.iter().zip(foreign) {
        cell.apply(update);
        cell.apply(Update::Mark);
    }

    let mut observed = HistogramReading::empty();
    for (bucket, bound) in observed.buckets.iter_mut().zip(BUCKETS) {
        *bucket = u64::from(0.5 <= bound);
    }
    observed.count = 1;
    observed.sum = 0.5;
    let readings: Vec<CellReading> = cells.iter().map(Cell::read).collect();
    assert_eq!(
        readings,
        [
            CellReading::Count(7),
            CellReading::Reading(Reading::Unsigned(3)),
            CellReading::Seconds(observed),
            CellReading::Info,
        ]
    );
}

#[test]
fn a_counter_saturates_at_its_largest_value() {
    let cell = Cell::starting(Update::Add(u64::MAX));

    cell.apply(Update::Add(1));

    assert_eq!(cell.read(), CellReading::Count(u64::MAX));
}

/// A layer that keeps the last event it saw.
struct Grab(Arc<std::sync::Mutex<Option<Collected>>>);

impl<S> Layer<S> for Grab
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        let mut collected = Collected::default();
        event.record(&mut collected);
        *self.0.lock().unwrap() = Some(collected);
    }
}

/// An event of `gateway_decisions_total` with `reason`, as the layer collects it.
fn decision(reason: &'static str) -> Collected {
    let keep = Arc::new(std::sync::Mutex::new(None));
    with_default(Registry::default().with(Grab(Arc::clone(&keep))), || {
        tracing::info!(metric = "gateway_decisions_total", reason, value = 1_u64);
    });
    keep.lock().unwrap().take().unwrap()
}

#[test]
fn a_series_published_while_an_event_waited_to_grow_the_family_takes_that_event() {
    let family = Family::new(spec_of("gateway_decisions_total"));
    let event = decision("allowed");
    let mut key = String::new();
    family.record(&event, &mut key);

    family.grow(&event, &key, Update::Add(1));

    let mut out = String::new();
    family.render(&mut out);
    assert!(
        out.contains("gateway_decisions_total{reason=\"allowed\"} 2\n"),
        "{out}"
    );
}

#[test]
fn events_recorded_from_many_threads_at_once_are_all_counted() {
    let family = Arc::new(Family::new(spec_of("gateway_decisions_total")));
    let threads: Vec<_> = (0..4)
        .map(|thread| {
            let family = Arc::clone(&family);
            std::thread::spawn(move || {
                let shared = decision("allowed");
                let own = decision(["a", "b", "c", "d"][thread]);
                let mut key = String::new();
                for _ in 0..1_000 {
                    family.record(&shared, &mut key);
                    family.record(&own, &mut key);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }

    let mut out = String::new();
    family.render(&mut out);
    assert!(out.contains("{reason=\"allowed\"} 4000\n"), "{out}");
    for reason in ["a", "b", "c", "d"] {
        assert!(
            out.contains(&format!("{{reason=\"{reason}\"}} 1000\n")),
            "{out}"
        );
    }
}

#[test]
fn label_sets_whose_values_join_to_the_same_text_stay_apart() {
    let text = rendered("access_log_dropped_total", || {
        tracing::info!(
            metric = "access_log_dropped_total",
            lane = "ab",
            class = "c",
            value = 1_u64
        );
        tracing::info!(
            metric = "access_log_dropped_total",
            lane = "a",
            class = "bc",
            value = 2_u64
        );
    });

    assert_eq!(
        lines(&text)[2..],
        [
            "access_log_dropped_total{lane=\"a\",class=\"bc\"} 2",
            "access_log_dropped_total{lane=\"ab\",class=\"c\"} 1",
        ]
    );
}

#[test]
fn the_series_of_a_metric_render_in_the_order_of_their_label_lists() {
    let text = rendered("access_log_dropped_total", || {
        for (lane, class) in [("b", "a"), ("a", "b"), ("a", "a-z"), ("a-z", "a")] {
            tracing::info!(
                metric = "access_log_dropped_total",
                lane,
                class,
                value = 1_u64
            );
        }
    });

    assert_eq!(
        lines(&text)[2..],
        [
            "access_log_dropped_total{lane=\"a\",class=\"a-z\"} 1",
            "access_log_dropped_total{lane=\"a\",class=\"b\"} 1",
            "access_log_dropped_total{lane=\"a-z\",class=\"a\"} 1",
            "access_log_dropped_total{lane=\"b\",class=\"a\"} 1",
        ]
    );
}
