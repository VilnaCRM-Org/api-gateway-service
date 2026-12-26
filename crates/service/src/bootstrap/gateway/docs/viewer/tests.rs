use axum::body::Body;
use axum::http::header::{CONTENT_LENGTH, CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt as _;
use iam_domain::PathNormalizer;
use rstest::rstest;

use super::{DocsPath, asset, for_method, page};
use crate::http::docs::DOCS_CONTENT_SECURITY_POLICY;

fn target(path: &str) -> Option<DocsPath> {
    DocsPath::of(&PathNormalizer::normalize(path).unwrap())
}

async fn body_of(response: Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

fn header<'response>(response: &'response Response, name: &str) -> Option<&'response str> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

#[rstest]
#[case::page("/api/docs", Some(DocsPath::Page))]
#[case::page_with_a_trailing_slash("/api/docs/", Some(DocsPath::Page))]
#[case::page_with_a_query("/api/docs?x=1", Some(DocsPath::Page))]
#[case::document("/api/docs/openapi.json", Some(DocsPath::Document))]
#[case::encoded_document("/api/docs/openapi%2Ejson", Some(DocsPath::Document))]
#[case::asset("/api/docs/swagger-ui.css", Some(DocsPath::Asset("swagger-ui.css".to_owned())))]
#[case::nested_asset("/api/docs/a/b.js", Some(DocsPath::Asset("a/b.js".to_owned())))]
#[case::below_the_document(
    "/api/docs/openapi.json/x",
    Some(DocsPath::Asset("openapi.json/x".to_owned()))
)]
#[case::longer_segment("/api/docsets", None)]
#[case::other_api_path("/api/projects", None)]
#[case::api("/api", None)]
#[case::root("/", None)]
#[case::other_prefix("/v1/docs", None)]
#[case::upper_case("/API/docs", None)]
fn names_what_a_path_below_api_docs_asks_for(
    #[case] path: &str,
    #[case] expected: Option<DocsPath>,
) {
    assert_eq!(target(path), expected);
}

#[tokio::test]
async fn the_page_is_html_with_its_policy() {
    let response = page(&Method::GET);

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, CONTENT_TYPE.as_str()),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        header(&response, CONTENT_SECURITY_POLICY.as_str()),
        Some(DOCS_CONTENT_SECURITY_POLICY)
    );
    let page = String::from_utf8(body_of(response).await).unwrap();
    assert!(page.contains("/api/docs/swagger-initializer.js"), "{page}");
}

#[tokio::test]
async fn head_of_the_page_has_its_length_and_policy_without_its_bytes() {
    let length = body_of(page(&Method::GET)).await.len();

    let response = page(&Method::HEAD);

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        header(&response, CONTENT_LENGTH.as_str()),
        Some(length.to_string().as_str())
    );
    assert!(header(&response, CONTENT_SECURITY_POLICY.as_str()).is_some());
    assert_eq!(body_of(response).await, Vec::<u8>::new());
}

#[tokio::test]
async fn the_start_up_script_loads_the_merged_document() {
    let response = asset("swagger-initializer.js", &Method::GET);

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        header(&response, CONTENT_TYPE.as_str())
            .unwrap()
            .starts_with("text/javascript")
    );
    let script = String::from_utf8(body_of(response).await).unwrap();
    assert!(script.contains("\"/api/docs/openapi.json\""), "{script}");
}

#[tokio::test]
async fn head_of_an_asset_has_its_type_and_length_without_its_bytes() {
    let length = body_of(asset("swagger-ui.css", &Method::GET)).await.len();

    let response = asset("swagger-ui.css", &Method::HEAD);

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        header(&response, CONTENT_TYPE.as_str())
            .unwrap()
            .starts_with("text/css")
    );
    assert_eq!(
        header(&response, CONTENT_LENGTH.as_str()),
        Some(length.to_string().as_str())
    );
    assert_eq!(body_of(response).await, Vec::<u8>::new());
}

#[tokio::test]
async fn an_unknown_asset_is_the_404_problem() {
    let response = asset("nested/nope.js", &Method::GET);

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header(&response, CONTENT_TYPE.as_str()),
        Some("application/problem+json")
    );
    let problem: serde_json::Value = serde_json::from_slice(&body_of(response).await).unwrap();
    assert_eq!(problem["status"], 404);
}

#[tokio::test]
async fn a_head_answer_claims_a_length_only_when_the_body_knows_it() {
    let chunks = futures_util::stream::iter([Ok::<_, std::io::Error>("chunk")]);

    let unknown = for_method(Response::new(Body::from_stream(chunks)), &Method::HEAD);
    let known = for_method(Response::new(Body::from("four")), &Method::HEAD);

    assert_eq!(header(&unknown, "content-length"), None);
    assert_eq!(header(&known, "content-length"), Some("4"));
    assert_eq!(body_of(known).await, b"");
}
