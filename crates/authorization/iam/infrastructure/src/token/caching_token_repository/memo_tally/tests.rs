use test_support::log::LogRecorder;

use super::{MemoTally, ratio};

fn reported(tally: &MemoTally) -> Vec<String> {
    let (recorder, guard) = LogRecorder::install();
    tally.report();
    drop(guard);
    recorder
        .lines()
        .iter()
        .filter(|line| line.field("metric") == Some("token_memo_hit_ratio"))
        .map(|line| {
            assert_eq!(line.target, "metrics");
            line.field("value").unwrap().to_owned()
        })
        .collect()
}

#[test]
fn without_a_lookup_the_ratio_is_zero() {
    assert_eq!(reported(&MemoTally::default()), ["0.0"]);
}

#[test]
fn a_resolution_that_ran_the_verifier_is_a_miss() {
    let tally = MemoTally::default();
    tally.lookup();
    tally.miss();

    assert_eq!(reported(&tally), ["0.0"]);
}

#[test]
fn three_hits_in_four_resolutions_make_three_quarters() {
    let tally = MemoTally::default();
    for _ in 0..4 {
        tally.lookup();
    }
    tally.miss();

    assert_eq!(reported(&tally), ["0.75"]);
}

#[test]
fn the_ratio_of_counts_beyond_32_bits_scales_down_together() {
    assert!((ratio(u64::MAX / 2, u64::MAX) - 0.5).abs() < 1e-6);
    assert!((ratio(1, 4) - 0.25).abs() < f64::EPSILON);
}
