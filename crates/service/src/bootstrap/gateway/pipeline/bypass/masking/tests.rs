use axum::body::{Body, Bytes, to_bytes};
use axum::http::StatusCode;
use axum::response::Response;
use iam_domain::{ForwardError, ServiceName};
use serde_json::{Value, json};

use super::{MASKED_MESSAGE, Masking, RESPONSE_LIMIT, mask, masked};

fn masking(limit: usize) -> Masking {
    Masking {
        subgraph: ServiceName::new("stub").unwrap(),
        limit,
    }
}

fn answer(content_type: Option<&str>, body: &str) -> Response {
    let mut builder = Response::builder().status(StatusCode::ACCEPTED);
    if let Some(content_type) = content_type {
        builder = builder.header("content-type", content_type);
    }
    builder.body(Body::from(body.to_owned())).unwrap()
}

async fn body_of(response: Response) -> Bytes {
    to_bytes(response.into_body(), usize::MAX).await.unwrap()
}

#[test]
fn a_body_without_errors_is_relayed_byte_for_byte_without_a_parse() {
    let body = Bytes::from_static(br#"{"data":{"projects":[{"name":"a"}]},  "extensions":{}}"#);
    let not_json = Bytes::from_static(b"{not json, but no error key");

    assert_eq!(masked(body.clone(), "stub").unwrap(), body);
    assert_eq!(masked(not_json.clone(), "stub").unwrap(), not_json);
}

#[test]
fn every_error_message_is_masked_and_names_the_subgraph_while_the_rest_is_kept() {
    let body = json!({
        "data": { "projectReport": null, "projects": [{ "name": "kept" }] },
        "errors": [
            {
                "message": "The project report is unavailable.",
                "path": ["projectReport"],
                "locations": [{ "line": 1, "column": 3 }],
                "extensions": { "code": "REPORT_UNAVAILABLE", "service": "spoofed" }
            },
            { "message": "Internal detail: db host 10.0.0.7" }
        ]
    })
    .to_string();

    let masked: Value =
        serde_json::from_slice(&masked(Bytes::from(body), "stub").unwrap()).unwrap();

    assert_eq!(
        masked,
        json!({
            "data": { "projectReport": null, "projects": [{ "name": "kept" }] },
            "errors": [
                {
                    "message": MASKED_MESSAGE,
                    "path": ["projectReport"],
                    "locations": [{ "line": 1, "column": 3 }],
                    "extensions": { "code": "REPORT_UNAVAILABLE", "service": "stub" }
                },
                { "message": MASKED_MESSAGE, "extensions": { "service": "stub" } }
            ]
        })
    );
}

#[test]
fn an_errors_key_spelled_with_an_escape_is_masked_too() {
    let body = Bytes::from_static(br#"{"\u0065rrors":[{"message":"secret"}]}"#);

    let masked: Value = serde_json::from_slice(&masked(body, "stub").unwrap()).unwrap();

    assert_eq!(masked["errors"][0]["message"], MASKED_MESSAGE);
}

#[test]
fn an_escape_in_data_without_errors_keeps_the_body() {
    let body = Bytes::from_static(br#"{"data":{"name":"Z\u00fcrich"}}"#);

    assert_eq!(masked(body.clone(), "stub").unwrap(), body);
}

#[test]
fn a_body_that_may_hold_errors_but_is_no_graphql_response_object_is_refused() {
    for (body, reason) in [
        (r#"{"errors": [{"message": "cut"#, "EOF while parsing"),
        (r#"["errors"]"#, "the answer is no object"),
        (r#"{"errors": "text"}"#, "`errors` is no list"),
        (r#"{"errors": ["text"]}"#, "an error is no object"),
        (
            r#"{"errors": [{"message": "m", "extensions": "text"}]}"#,
            "`extensions` is no object",
        ),
    ] {
        let error = masked(Bytes::from(body), "stub").unwrap_err().to_string();
        assert!(error.starts_with(reason), "{body}: {error}");
    }
}

#[tokio::test]
async fn a_json_answer_with_errors_is_masked_with_its_status_and_a_new_length() {
    let body = r#"{"data":null,"errors":[{"message":"The project report is unavailable."}]}"#;

    for content_type in [
        "application/json",
        "Application/JSON; charset=utf-8",
        "application/graphql-response+json",
    ] {
        let response = mask(&masking(1_024), answer(Some(content_type), body))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let length: usize = response.headers()["content-length"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = body_of(response).await;
        assert_eq!(length, bytes.len(), "{content_type}");
        let document: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(document["errors"][0]["message"], MASKED_MESSAGE);
    }
}

#[tokio::test]
async fn a_json_answer_without_errors_keeps_its_body() {
    let body = r#"{"data":{"projects":[]}}"#;

    let response = mask(&masking(1_024), answer(Some("application/json"), body))
        .await
        .unwrap();

    assert_eq!(response.headers()["content-length"], "24");
    assert_eq!(&body_of(response).await[..], body.as_bytes());
}

#[tokio::test]
async fn a_successful_answer_above_the_request_body_limit_is_relayed_byte_for_byte() {
    let projects = "x".repeat(100 * 1_024);
    let body = format!(r#"{{"data":{{"projects":["{projects}"]}}}}"#);
    let masking = Masking::new(ServiceName::new("stub").unwrap());

    let response = mask(&masking, answer(Some("application/json"), &body))
        .await
        .unwrap();

    assert_eq!(response.headers()["content-length"], body.len().to_string());
    assert_eq!(&body_of(response).await[..], body.as_bytes());
    assert_eq!(RESPONSE_LIMIT, 33_554_432);
    assert_eq!(masking.limit, RESPONSE_LIMIT);
}

#[tokio::test]
async fn an_answer_the_masking_cannot_read_is_a_failed_upstream() {
    let body = r#"{"errors":[{"message":"secret"}]}"#;
    let mut encoded = answer(Some("application/json"), body);
    encoded
        .headers_mut()
        .insert("content-encoding", "gzip".parse().unwrap());

    for (response, limit, case) in [
        (answer(Some("text/html"), "<h1>secret</h1>"), 1_024, "html"),
        (answer(None, body), 1_024, "no content type"),
        (encoded, 1_024, "encoded"),
        (answer(Some("application/json"), body), 8, "above the limit"),
        (
            answer(Some("application/json"), "{\"errors\":"),
            1_024,
            "invalid",
        ),
    ] {
        assert_eq!(
            mask(&masking(limit), response).await.err(),
            Some(ForwardError::Upstream),
            "{case}"
        );
    }
}
