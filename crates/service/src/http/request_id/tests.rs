use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request};
use axum::middleware::from_fn;
use axum::routing::get;
use rstest::rstest;
use tower::{ServiceBuilder, ServiceExt as _};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};

use super::*;

fn router() -> Router {
    Router::new()
        .route("/", get(|| std::future::ready("ok")))
        .layer(
            ServiceBuilder::new()
                .layer(from_fn(sanitize_request_id))
                .layer(SetRequestIdLayer::new(REQUEST_ID_HEADER, MakeRequestUuid))
                .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER)),
        )
}

async fn echoed(value: Option<&[u8]>) -> String {
    let mut request = Request::get("/").body(Body::empty()).unwrap();
    if let Some(value) = value {
        request
            .headers_mut()
            .insert(REQUEST_ID_HEADER, HeaderValue::from_bytes(value).unwrap());
    }
    let response = router().oneshot(request).await.unwrap();
    response
        .headers()
        .get(REQUEST_ID_HEADER)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

const LOWER: &str = "0190f2a8-7b3c-4d4e-8f10-1234567890ab";
const UPPER: &str = "0190F2A8-7B3C-7D4E-8F10-1234567890AB";

#[rstest]
#[case::lower(LOWER)]
#[case::upper(UPPER)]
#[tokio::test]
async fn echoes_a_uuid_unchanged(#[case] value: &str) {
    assert_eq!(echoed(Some(value.as_bytes())).await, value);
}

#[rstest]
#[case::a_word(b"abc-123_x.y".to_vec())]
#[case::an_email_without_its_sign(b"john.doe-example.com".to_vec())]
#[case::a_text_of_the_same_length(vec![b'a'; 36])]
#[case::no_hyphens(LOWER.replace('-', "").into_bytes())]
#[case::braces(format!("{{{LOWER}}}").into_bytes())]
#[case::urn(format!("urn:uuid:{LOWER}").into_bytes())]
#[case::a_letter_too_many(format!("{LOWER}a").into_bytes())]
#[case::no_hex_digit(LOWER.replace('a', "g").into_bytes())]
#[case::empty(Vec::new())]
#[case::non_ascii("\u{e9}".repeat(18).into_bytes())]
#[case::no_text(vec![0xff; 36])]
#[tokio::test]
async fn replaces_anything_else_with_a_uuid(#[case] value: Vec<u8>) {
    let id = echoed(Some(&value)).await;

    assert_ne!(id.as_bytes(), value.as_slice());
    assert!(is_acceptable(id.as_bytes()), "{id} is not a UUID");
}

#[tokio::test]
async fn generates_a_uuid_when_the_header_is_absent() {
    let id = echoed(None).await;

    assert!(is_acceptable(id.as_bytes()), "{id} is not a UUID");
}
