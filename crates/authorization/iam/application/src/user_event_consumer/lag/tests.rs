use std::time::Duration;

use iam_domain::UserEventLagReader as _;

use super::UserEventLagGauge;

#[tokio::test]
async fn a_new_gauge_reports_a_consumer_that_is_caught_up() {
    assert_eq!(
        UserEventLagGauge::new().lag().await.unwrap(),
        Duration::ZERO
    );
}

#[tokio::test]
async fn the_gauge_reports_the_last_lag_in_milliseconds_to_every_clone() {
    let gauge = UserEventLagGauge::new();
    let reader = gauge.clone();

    gauge.record(Duration::from_micros(2_500_900));

    assert_eq!(reader.lag().await.unwrap(), Duration::from_millis(2_500));
}

#[tokio::test]
async fn a_lag_beyond_the_range_of_the_gauge_saturates() {
    let gauge = UserEventLagGauge::new();

    gauge.record(Duration::MAX);

    assert_eq!(gauge.lag().await.unwrap(), Duration::from_millis(u64::MAX));
}
