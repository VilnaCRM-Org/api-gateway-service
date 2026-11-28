use super::{Kind, Plane, counter, gauge, histogram, info, state};

const LABELS: &[&str] = &["reason"];
const NO_LABELS: &[&str] = &[];

#[test]
fn a_counter_counts_events_or_reads_its_amount_field() {
    let counted = counter("a_total", "A.", Plane::Gateway, None, LABELS);
    let summed = counter("b_total", "B.", Plane::Control, Some("value"), &[]);

    assert_eq!(counted.kind, Kind::Counter);
    assert_eq!((counted.value, counted.labels), (None, LABELS));
    assert_eq!(summed.plane, Plane::Control);
    assert_eq!(summed.value, Some("value"));
    assert!(!counted.latest_only && !summed.latest_only);
}

#[test]
fn a_gauge_reads_its_value_field_and_keeps_every_series() {
    let spec = gauge("a_gauge", "A.", Plane::Gateway, "streams");

    assert_eq!(spec.kind, Kind::Gauge);
    assert_eq!(spec.value, Some("streams"));
    assert_eq!(spec.labels, NO_LABELS);
    assert!(!spec.latest_only);
}

#[test]
fn a_histogram_reads_the_seconds_field() {
    let spec = histogram("a_seconds", "A.", Plane::Control, LABELS);

    assert_eq!(spec.kind, Kind::Histogram);
    assert_eq!(spec.value, Some("seconds"));
    assert_eq!(spec.labels, LABELS);
    assert!(!spec.latest_only);
}

#[test]
fn an_info_metric_has_no_reading_and_keeps_only_the_latest_labels() {
    let spec = info("a_info", "A.", Plane::Gateway, LABELS);

    assert_eq!(spec.kind, Kind::Info);
    assert_eq!(spec.value, None);
    assert_eq!(spec.labels, LABELS);
    assert!(spec.latest_only);
}

#[test]
fn a_state_gauge_reads_the_value_field_and_keeps_only_the_latest_labels() {
    let spec = state("a_state", "A.", Plane::Control, LABELS);

    assert_eq!(spec.kind, Kind::Gauge);
    assert_eq!(spec.value, Some("value"));
    assert!(spec.latest_only);
}
