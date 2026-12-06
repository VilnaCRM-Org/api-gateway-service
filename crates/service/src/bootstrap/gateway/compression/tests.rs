use axum::body::Bytes;
use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, VARY};
use axum::http::{HeaderValue, StatusCode};
use http_body_util::BodyExt as _;
use rstest::rstest;

use tower_http::decompression::DecompressionLayer;

use super::*;

/// A JSON body of `size` bytes.
fn json_of(size: usize) -> Vec<u8> {
    let filler = size.saturating_sub(11);
    format!(r#"{{"data":"{}"}}"#, "x".repeat(filler)).into_bytes()
}

/// The response of the router: `body` as `content_type`, with its `Content-Length`.
fn routed(body: &[u8], content_type: &str) -> Response {
    let mut response = Response::new(Body::from(body.to_vec()));
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap());
    headers.insert(CONTENT_LENGTH, HeaderValue::from(body.len()));
    response
}

fn accepting(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_str(value).unwrap());
    headers
}

/// The body of `response` decoded by its `Content-Encoding`.
async fn decoded(response: Response) -> Bytes {
    let mut slot = Some(response);
    let service = DecompressionLayer::new().layer(service_fn(move |_request: Request<()>| {
        ready(Ok::<_, Infallible>(slot.take().unwrap()))
    }));
    let response = service.oneshot(Request::new(())).await.unwrap();
    response.into_body().collect().await.unwrap().to_bytes()
}

async fn bytes_of(response: Response) -> Bytes {
    response.into_body().collect().await.unwrap().to_bytes()
}

#[rstest]
#[case::every_coding_on_a_tie_prefers_zstd("zstd, br, gzip", Some(Coding::Zstd))]
#[case::the_order_of_the_field_does_not_matter("gzip, br, zstd", Some(Coding::Zstd))]
#[case::br_before_gzip_on_a_tie("gzip;q=0.8, br;q=0.8", Some(Coding::Br))]
#[case::gzip_alone("gzip", Some(Coding::Gzip))]
#[case::x_gzip_is_gzip("x-gzip", Some(Coding::Gzip))]
#[case::the_case_of_a_coding_does_not_matter("GZIP", Some(Coding::Gzip))]
#[case::br_alone("br", Some(Coding::Br))]
#[case::the_highest_q_value_wins("zstd;q=0.5, gzip", Some(Coding::Gzip))]
#[case::the_first_entry_of_a_coding_counts("gzip;q=0.2, br;q=0.5, gzip", Some(Coding::Br))]
#[case::the_wildcard_offers_every_coding("*", Some(Coding::Zstd))]
#[case::a_refused_coding_is_not_offered_by_the_wildcard("zstd;q=0, *", Some(Coding::Br))]
#[case::identity_preferred_over_every_coding("gzip;q=0.5, identity", None)]
#[case::only_identity("identity", None)]
#[case::only_unsupported_codings("deflate, compress", None)]
#[case::every_coding_refused("zstd;q=0, br;q=0, gzip;q=0", None)]
#[case::an_invalid_q_value_is_ignored("gzip;q=2", None)]
#[case::an_empty_field("", None)]
fn the_coding_is_negotiated_from_accept_encoding(
    #[case] accepted: &str,
    #[case] expected: Option<Coding>,
) {
    assert_eq!(negotiate(&accepting(accepted)), expected);
}

#[test]
fn a_request_without_accept_encoding_receives_no_coding() {
    assert_eq!(negotiate(&HeaderMap::new()), None);
}

#[test]
fn only_a_federated_request_is_given_a_coding() {
    let headers = accepting("zstd, br, gzip");

    assert_eq!(EdgeCompression::coding(true, &headers), Some(Coding::Zstd));
    assert_eq!(EdgeCompression::coding(false, &headers), None);
}

#[rstest]
#[case::zstd(Coding::Zstd, "zstd")]
#[case::br(Coding::Br, "br")]
#[case::gzip(Coding::Gzip, "gzip")]
#[tokio::test]
async fn a_large_federated_response_is_compressed_with_the_coding_and_decodes_to_the_body(
    #[case] coding: Coding,
    #[case] content_encoding: &str,
) {
    let body = json_of(10 * 1024);

    let response = EdgeCompression::DEFAULT
        .apply(Some(coding), routed(&body, "application/json"))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_ENCODING], content_encoding);
    assert_eq!(response.headers()[VARY], "accept-encoding");
    assert!(response.headers().get(CONTENT_LENGTH).is_none());
    assert_eq!(decoded(response).await, body);
}

#[tokio::test]
async fn a_response_of_exactly_the_threshold_is_compressed_and_one_byte_less_is_not() {
    let compression = EdgeCompression::new(DEFAULT_MIN_BYTES);
    let at = json_of(1_024);
    let below = json_of(1_023);
    assert_eq!((at.len(), below.len()), (1_024, 1_023));

    let compressed = compression
        .apply(Some(Coding::Gzip), routed(&at, "application/json"))
        .await;
    let plain = compression
        .apply(Some(Coding::Gzip), routed(&below, "application/json"))
        .await;

    assert_eq!(compressed.headers()[CONTENT_ENCODING], "gzip");
    assert!(plain.headers().get(CONTENT_ENCODING).is_none());
    assert_eq!(plain.headers()[CONTENT_LENGTH], "1023");
    assert_eq!(bytes_of(plain).await, below);
}

#[tokio::test]
async fn the_threshold_is_the_configured_one() {
    let body = json_of(2_000);

    let response = EdgeCompression::new(4_096)
        .apply(Some(Coding::Zstd), routed(&body, "application/json"))
        .await;

    assert!(response.headers().get(CONTENT_ENCODING).is_none());
    assert_eq!(bytes_of(response).await, body);
}

#[tokio::test]
async fn without_a_coding_the_response_is_relayed_untouched() {
    let body = json_of(10 * 1024);

    let response = EdgeCompression::DEFAULT
        .apply(None, routed(&body, "application/json"))
        .await;

    assert!(response.headers().get(CONTENT_ENCODING).is_none());
    assert!(response.headers().get(VARY).is_none());
    assert_eq!(bytes_of(response).await, body);
}

#[tokio::test]
async fn a_response_the_router_already_encoded_is_not_compressed_again() {
    let body = json_of(10 * 1024);
    let mut encoded = routed(&body, "application/json");
    encoded
        .headers_mut()
        .insert(CONTENT_ENCODING, HeaderValue::from_static("br"));

    let response = EdgeCompression::DEFAULT
        .apply(Some(Coding::Zstd), encoded)
        .await;

    assert_eq!(response.headers()[CONTENT_ENCODING], "br");
    assert_eq!(bytes_of(response).await, body);
}

#[tokio::test]
async fn an_event_stream_is_never_compressed() {
    let body = json_of(10 * 1024);

    let response = EdgeCompression::DEFAULT
        .apply(Some(Coding::Zstd), routed(&body, "text/event-stream"))
        .await;

    assert!(response.headers().get(CONTENT_ENCODING).is_none());
    assert_eq!(bytes_of(response).await, body);
}
