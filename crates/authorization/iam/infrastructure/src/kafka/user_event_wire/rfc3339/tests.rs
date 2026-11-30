use rstest::rstest;

use super::micros_since_epoch;

#[rstest]
#[case("1970-01-01T00:00:00Z", Some(0))]
#[case("1970-01-01T00:00:01Z", Some(1_000_000))]
#[case("2023-11-14T22:13:20Z", Some(1_700_000_000_000_000))]
#[case("2023-11-14T22:13:20.5Z", Some(1_700_000_000_500_000))]
#[case("2023-11-14T22:13:20.123456789Z", Some(1_700_000_000_123_456))]
#[case("2023-11-15T00:13:20+02:00", Some(1_700_000_000_000_000))]
#[case("2023-11-14T17:13:20-05:00", Some(1_700_000_000_000_000))]
#[case("2023-11-14 22:13:20+00:00", Some(1_700_000_000_000_000))]
#[case("2024-02-29T00:00:00Z", Some(1_709_164_800_000_000))]
#[case("2000-03-01T00:00:00Z", Some(951_868_800_000_000))]
fn an_rfc_3339_time_becomes_microseconds_since_1970(
    #[case] text: &str,
    #[case] expected: Option<u64>,
) {
    assert_eq!(micros_since_epoch(text), expected);
}

#[rstest]
#[case("")]
#[case("yesterday")]
#[case("2023-11-14")]
#[case("2023-11-14T22:13:20")]
#[case("2023-13-14T22:13:20Z")]
#[case("2023-02-29T22:13:20Z")]
#[case("1900-02-29T00:00:00Z")]
#[case("2023-11-14T24:13:20Z")]
#[case("2023-11-14T22:60:20Z")]
#[case("2023-11-14T22:13:20.Z")]
#[case("2023-11-14T22:13:20+0200")]
#[case("2023-11-14T22:13:20+24:00")]
#[case("2023-11-14-22:13:20Z")]
#[case("1969-12-31T23:59:59Z")]
#[case("23-11-14T22:13:20Z")]
fn text_that_is_not_an_rfc_3339_time_of_1970_or_later_is_refused(#[case] text: &str) {
    assert_eq!(micros_since_epoch(text), None);
}
