use std::future::{Ready, pending, poll_fn, ready};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use redis::{RedisError, RedisResult};
use tokio::time::Instant;

use super::{ATTEMPT_LIMIT, Connecting};

type Fake = Arc<Connecting<&'static str>>;

fn fake() -> Fake {
    Arc::new(Connecting::empty())
}

fn opens(connection: &'static str) -> impl FnOnce() -> Ready<RedisResult<&'static str>> {
    move || ready(Ok(connection))
}

/// Opens `"slow"` after `delay` and counts the attempt.
async fn slowly(delay: Duration, attempts: Arc<AtomicUsize>) -> RedisResult<&'static str> {
    attempts.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(delay).await;
    Ok("slow")
}

#[tokio::test(start_paused = true)]
async fn an_attempt_that_never_finishes_ends_at_its_own_limit() {
    let connecting = fake();
    let started = Instant::now();

    let outcome = connecting.connected(pending::<RedisResult<_>>).await;

    let error = outcome.unwrap_err();
    assert!(error.is_timeout(), "got {error}");
    assert_eq!(started.elapsed(), ATTEMPT_LIMIT);
    let next = connecting.connected(opens("next")).await.unwrap();
    assert_eq!(next, (1, "next"));
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_gives_up_does_not_cancel_the_attempt() {
    let connecting = fake();
    let attempts = Arc::new(AtomicUsize::new(0));
    let open = || slowly(Duration::from_millis(30), Arc::clone(&attempts));

    let bound = Duration::from_millis(10);
    let first = tokio::time::timeout(bound, connecting.connected(open)).await;
    let second = connecting.connected(opens("unused")).await.unwrap();

    assert!(first.is_err());
    assert_eq!(second, (1, "slow"));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(connecting.slot.cached(), Some((1, "slow")));
}

#[tokio::test]
async fn the_callers_that_wait_for_a_failed_attempt_share_its_error() {
    let connecting = fake();
    let refused = || ready(Err(RedisError::from(std::io::Error::other("refused"))));

    let (first, second) = tokio::join!(
        connecting.connected(refused),
        connecting.connected(opens("unused")),
    );

    let (first, second) = (first.unwrap_err(), second.unwrap_err());
    assert!(Arc::ptr_eq(&first, &second), "{first} and {second}");
    let next = connecting.connected(opens("next")).await.unwrap();
    assert_eq!(next, (1, "next"));
}

#[tokio::test]
async fn an_attempt_that_panics_fails_its_callers_and_is_forgotten() {
    let connecting = fake();

    let outcome = connecting
        .connected(async || panic!("the attempt panics"))
        .await;

    let error = outcome.unwrap_err().to_string();
    assert!(error.contains("ended without an answer"), "got {error}");
    let next = connecting.connected(opens("next")).await.unwrap();
    assert_eq!(next, (1, "next"));
}

#[tokio::test]
async fn a_connection_cached_since_the_caller_looked_starts_no_attempt() {
    let connecting = fake();
    connecting.slot.store("cached");

    let attempt = connecting.join(opens("unused"));

    let answer = poll_fn(|context| attempt.poll(context)).await.unwrap();
    assert_eq!(answer, (1, "cached"));
}

#[tokio::test(start_paused = true)]
async fn every_call_that_waits_for_an_attempt_is_woken_with_its_connection() {
    let connecting = fake();
    let attempts = Arc::new(AtomicUsize::new(0));
    let open = || slowly(Duration::from_millis(30), Arc::clone(&attempts));
    let started = Instant::now();

    let (first, second, third) = tokio::join!(
        connecting.connected(open),
        connecting.connected(opens("unused")),
        connecting.connected(opens("unused")),
    );

    assert_eq!(first.unwrap(), (1, "slow"));
    assert_eq!(second.unwrap(), (1, "slow"));
    assert_eq!(third.unwrap(), (1, "slow"));
    assert_eq!(started.elapsed(), Duration::from_millis(30));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}
