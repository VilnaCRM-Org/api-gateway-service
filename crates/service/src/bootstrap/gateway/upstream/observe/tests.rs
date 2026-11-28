use std::time::Duration;

use iam_domain::Zone;
use test_support::log::{LogLine, LogRecorder};
use tokio::time::Instant;

use super::{Accepted, Residence, ZoneTally, ratio, round_trip};

fn zone(name: &str) -> Zone {
    Zone::new(name).unwrap()
}

fn metric_lines(recorder: &LogRecorder, metric: &str) -> Vec<LogLine> {
    recorder
        .lines()
        .into_iter()
        .filter(|line| line.field("metric") == Some(metric))
        .collect()
}

#[test]
fn the_ratio_of_two_counts_is_a_fraction() {
    assert!((ratio(1, 4) - 0.25).abs() < f64::EPSILON);
    assert!((ratio(3, 3) - 1.0).abs() < f64::EPSILON);
    assert!(ratio(0, 5).abs() < f64::EPSILON);
    assert!(ratio(0, 0).abs() < f64::EPSILON);
}

#[test]
fn the_ratio_of_counts_beyond_32_bits_scales_down_together() {
    let whole = u64::MAX;
    assert!((ratio(whole / 2, whole) - 0.5).abs() < 1e-6);
}

#[test]
fn an_attempt_across_a_zone_raises_the_ratio() {
    let (recorder, _guard) = LogRecorder::install();
    let tally = ZoneTally::default();
    let (own, same, other) = (zone("zone-a"), zone("zone-a"), zone("zone-b"));

    tally.attempted(Some(&own), Some(&same));
    tally.attempted(Some(&own), Some(&other));

    let lines = metric_lines(&recorder, "upstream_cross_zone_ratio");
    let values: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.field("value"))
        .collect();
    assert_eq!(values, ["0.0", "0.5"]);
    assert!(lines.iter().all(|line| line.target == "metrics"));
}

#[test]
fn an_attempt_with_an_unknown_zone_is_not_counted() {
    let (recorder, _guard) = LogRecorder::install();
    let tally = ZoneTally::default();
    let known = zone("zone-a");

    tally.attempted(None, Some(&known));
    tally.attempted(Some(&known), None);
    tally.attempted(None, None);

    assert_eq!(
        metric_lines(&recorder, "upstream_cross_zone_ratio"),
        Vec::new()
    );
}

#[test]
fn the_round_trip_names_the_zone_of_the_endpoint() {
    let (recorder, _guard) = LogRecorder::install();

    round_trip(Some(&zone("eu-central-1a")), Duration::from_millis(250));
    round_trip(Some(&zone("zone.a")), Duration::from_secs(1));
    round_trip(None, Duration::ZERO);

    let lines = metric_lines(&recorder, "upstream_rtt_seconds");
    let seen: Vec<(&str, &str)> = lines
        .iter()
        .map(|line| (line.field("zone").unwrap(), line.field("seconds").unwrap()))
        .collect();
    assert_eq!(
        seen,
        [
            ("eu-central-1a", "0.25"),
            ("zone_a", "1.0"),
            ("unknown", "0.0")
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_residence_adds_the_time_before_the_upstream_to_the_time_of_the_relay() {
    let (recorder, _guard) = LogRecorder::install();
    let accepted = Accepted::now();
    tokio::time::advance(Duration::from_millis(30)).await;
    let written = Instant::now();
    tokio::time::advance(Duration::from_secs(5)).await;
    let residence = Residence::answered(Some(accepted), written).unwrap();
    tokio::time::advance(Duration::from_millis(20)).await;

    residence.finish();

    let lines = metric_lines(&recorder, "gateway_residence_seconds");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].field("seconds"), Some("0.05"));
    assert_eq!(lines[0].target, "metrics");
}

#[test]
fn a_request_without_an_accept_time_has_no_residence() {
    assert!(Residence::answered(None, Instant::now()).is_none());
}
