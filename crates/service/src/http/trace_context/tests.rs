use axum::http::HeaderValue;
use rstest::rstest;

use super::*;

const TRACE_ID: &str = "0af7651916cd43dd8448eb211c80319c";

fn headers(traceparent: &[u8]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(TRACEPARENT, HeaderValue::from_bytes(traceparent).unwrap());
    headers
}

#[rstest]
#[case("00")]
#[case("01")]
fn the_trace_of_a_valid_header_is_known(#[case] version: &str) {
    let header = format!("{version}-{TRACE_ID}-b7ad6b7169203331-01");

    assert_eq!(
        inbound_trace_id(&headers(header.as_bytes())),
        Some(TRACE_ID)
    );
}

#[rstest]
#[case::empty(b"")]
#[case::no_text(b"\xff")]
#[case::short_trace(b"00-0af7-b7ad6b7169203331-01")]
#[case::zero_trace(b"00-00000000000000000000000000000000-b7ad6b7169203331-01")]
#[case::zero_parent(b"00-0af7651916cd43dd8448eb211c80319c-0000000000000000-01")]
#[case::upper_case(b"00-0AF7651916CD43DD8448EB211C80319C-b7ad6b7169203331-01")]
#[case::forbidden_version(b"ff-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01")]
#[case::bad_version(b"0-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01")]
#[case::bad_parent(b"00-0af7651916cd43dd8448eb211c80319c-b7ad-01")]
#[case::bad_flags(b"00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-1")]
#[case::missing_flags(b"00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331")]
#[case::extra_part(b"00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01-x")]
fn an_invalid_header_names_no_trace(#[case] header: &[u8]) {
    assert_eq!(inbound_trace_id(&headers(header)), None);
}

#[test]
fn a_request_without_the_header_has_no_trace() {
    assert_eq!(inbound_trace_id(&HeaderMap::new()), None);
}
