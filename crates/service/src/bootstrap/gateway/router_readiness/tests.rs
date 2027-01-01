use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::uri::PathAndQuery;
use iam_application::{EndpointDirectory, ZoneSource};
use iam_domain::WatchTarget;
use test_support::log::LogRecorder;
use test_support::rng::FakeRng;
use tokio::time::Instant;

use super::{
    ForwarderRouterProbe, ROUTER_CHECK_INTERVAL, ROUTER_CHECK_TIMEOUT, RouterProbe, RouterReadiness,
};
use crate::bootstrap::gateway::upstream::HyperUpstreamForwarder;

/// A router that answers after `delay`, ready or not, and counts the times it was asked.
#[derive(Debug)]
struct FakeRouter {
    calls: AtomicUsize,
    ready: AtomicBool,
    delay: Duration,
}

impl FakeRouter {
    fn new(ready: bool, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            ready: AtomicBool::new(ready),
            delay,
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::SeqCst);
    }

    async fn answer(&self) -> bool {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        self.ready.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl RouterProbe for FakeRouter {
    async fn answers_ready(&self) -> bool {
        self.answer().await
    }
}

fn readiness(router: &Arc<FakeRouter>) -> Arc<RouterReadiness> {
    Arc::new(RouterReadiness::new(Arc::<FakeRouter>::clone(router)))
}

#[tokio::test(start_paused = true)]
async fn a_router_that_answers_ready_is_ready_and_one_that_answers_unready_is_not() {
    let up = FakeRouter::new(true, Duration::from_millis(5));
    let down = FakeRouter::new(false, Duration::from_millis(5));

    assert!(readiness(&up).is_ready().await);
    assert!(!readiness(&down).is_ready().await);
}

#[tokio::test(start_paused = true)]
async fn an_answer_stands_for_one_second_and_the_router_is_asked_again_after_it() {
    let router = FakeRouter::new(false, Duration::ZERO);
    let readiness = readiness(&router);

    assert!(!readiness.is_ready().await);
    router.set_ready(true);
    tokio::time::advance(Duration::from_millis(999)).await;
    let cached = readiness.is_ready().await;
    tokio::time::advance(Duration::from_millis(1)).await;
    let checked = readiness.is_ready().await;

    assert!(!cached);
    assert!(checked);
    assert_eq!(router.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_router_that_does_not_answer_within_500_ms_is_not_ready_after_500_ms() {
    let router = FakeRouter::new(true, Duration::from_secs(5));
    let readiness = readiness(&router);
    let began = Instant::now();
    let (log, _guard) = LogRecorder::install();

    let ready = readiness.is_ready().await;

    assert!(!ready);
    assert_eq!(began.elapsed(), ROUTER_CHECK_TIMEOUT);
    assert_eq!(
        log.failures(),
        [
            "WARN the federation router is not ready operation=router.ready dependency=upstream \
             error.kind=timeout error=deadline has elapsed duration_ms=500"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_router_is_asked_at_most_once_per_second_whatever_the_probe_rate() {
    let router = FakeRouter::new(true, Duration::from_secs(5));
    let readiness = readiness(&router);
    let began = Instant::now();
    let mut answers = Vec::new();

    while began.elapsed() < Duration::from_secs(5) {
        let probes: Vec<_> = (0..50)
            .map(|_| {
                let readiness = Arc::clone(&readiness);
                tokio::spawn(async move { readiness.is_ready().await })
            })
            .collect();
        for probe in probes {
            answers.push(probe.await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(answers.iter().all(|ready| !ready));
    assert!(answers.len() > 1000, "{}", answers.len());
    assert!(router.calls() <= 5, "{}", router.calls());
}

#[tokio::test(start_paused = true)]
async fn a_router_ready_again_makes_the_pod_ready_within_two_seconds() {
    let router = FakeRouter::new(false, Duration::from_millis(20));
    let readiness = readiness(&router);
    assert!(!readiness.is_ready().await);

    router.set_ready(true);
    let recovered = Instant::now();
    while !readiness.is_ready().await {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert!(recovered.elapsed() <= Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn startup_passes_for_good_once_the_router_was_ready() {
    let router = FakeRouter::new(false, Duration::ZERO);
    let readiness = readiness(&router);

    let before = readiness.has_started().await;
    router.set_ready(true);
    tokio::time::advance(ROUTER_CHECK_INTERVAL).await;
    let first = readiness.has_started().await;
    router.set_ready(false);
    tokio::time::advance(ROUTER_CHECK_INTERVAL).await;
    let later = readiness.has_started().await;
    let ready = readiness.is_ready().await;

    assert!(!before);
    assert!(first);
    assert!(later);
    assert!(!ready);
}

#[tokio::test]
async fn the_forwarder_probe_asks_the_router_of_the_forwarder() {
    let directory = EndpointDirectory::new(ZoneSource {
        peers: WatchTarget {
            namespace: "vilnacrm".to_owned(),
            service: "iam-gateway-peers".to_owned(),
        },
        pod: None,
        explicit: None,
    });
    let forwarder =
        HyperUpstreamForwarder::new(directory.view(), true, Arc::new(FakeRng::seeded(9)));
    let probe =
        ForwarderRouterProbe::new(Arc::new(forwarder), PathAndQuery::from_static("/readiness"));

    assert!(
        !probe.answers_ready().await,
        "a forwarder without a router has nothing ready"
    );
}
