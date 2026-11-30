use std::time::Duration;

use super::CheckRequest;

#[test]
fn a_request_is_pending_until_it_is_taken() {
    let request = CheckRequest::new();
    assert!(!request.is_pending());
    assert!(!request.take());

    request.request();
    assert!(request.is_pending());
    assert!(request.take());

    assert!(!request.is_pending());
    assert!(!request.take());
}

#[test]
fn a_restored_request_is_pending_again() {
    let request = CheckRequest::new();
    request.request();
    assert!(request.take());

    request.restore();

    assert!(request.is_pending());
}

#[tokio::test]
async fn a_request_wakes_the_loop_once() {
    let request = CheckRequest::new();
    let wake = request.wake();

    request.request();

    tokio::time::timeout(Duration::from_secs(1), wake.notified())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_restored_request_does_not_wake_the_loop() {
    let request = CheckRequest::new();
    let wake = request.wake();

    request.restore();

    let woken = tokio::time::timeout(Duration::from_millis(50), wake.notified()).await;
    assert!(woken.is_err());
}
