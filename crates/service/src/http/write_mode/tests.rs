use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::middleware::from_fn;
use axum::routing::get;
use iam_application::write_mode_request::{record, requested};
use iam_domain::WriteMode;
use tower::ServiceExt as _;

use super::scope_write_mode;

async fn record_and_report() -> &'static str {
    record(Some(WriteMode::Propagated));
    match requested() {
        Some(WriteMode::Propagated) => "propagated",
        Some(WriteMode::Published) => "published",
        None => "none",
    }
}

async fn report() -> &'static str {
    if requested().is_some() {
        "leaked"
    } else {
        "clean"
    }
}

fn app() -> Router {
    Router::new()
        .route("/record", get(record_and_report))
        .route("/report", get(report))
        .layer(from_fn(scope_write_mode))
}

async fn body_of(path: &str) -> String {
    let response = app()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 64)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn a_mode_recorded_by_a_handler_is_visible_inside_the_request() {
    assert_eq!(body_of("/record").await, "propagated");
}

#[tokio::test]
async fn a_new_request_starts_without_a_mode() {
    assert_eq!(body_of("/report").await, "clean");
}
