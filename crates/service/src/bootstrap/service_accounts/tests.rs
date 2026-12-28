use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use iam_domain::{Credential, ReviewedServiceAccount, ServiceAccountReview, TokenRejection};
use iam_infrastructure::KubernetesSettings;
use sqlx::postgres::PgPoolOptions;

use super::{LimitedReview, MAX_CONCURRENT_REVIEWS, REVIEW_TIMEOUT, wire};
use crate::bootstrap::BootstrapError;
use crate::cli::ServiceAccountArgs;
use crate::config::Config;
use crate::config::tests::valid;

/// A review that takes `delay` and counts how many run at once.
#[derive(Debug, Default)]
struct SlowReview {
    delay: Duration,
    running: AtomicUsize,
    peak: AtomicUsize,
}

#[async_trait::async_trait]
impl ServiceAccountReview for SlowReview {
    async fn review(
        &self,
        _: &Credential,
        audience: &str,
    ) -> Result<ReviewedServiceAccount, TokenRejection> {
        let running = self
            .running
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        self.peak.fetch_max(running, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        self.running.fetch_sub(1, Ordering::SeqCst);
        Ok(ReviewedServiceAccount {
            username: "account".to_owned(),
            audiences: vec![audience.to_owned()],
            pod_bound: true,
        })
    }
}

fn slow(delay: Duration) -> Arc<SlowReview> {
    Arc::new(SlowReview {
        delay,
        ..SlowReview::default()
    })
}

fn credential() -> Credential {
    Credential::new("token".to_owned())
}

#[tokio::test(start_paused = true)]
async fn a_review_within_the_deadline_passes_the_answer_on() {
    let review = LimitedReview::new(slow(Duration::from_millis(2_999)), REVIEW_TIMEOUT);

    let account = review.review(&credential(), "iam-control").await.unwrap();

    assert_eq!(account.audiences, ["iam-control"]);
}

#[tokio::test(start_paused = true)]
async fn a_review_past_the_deadline_is_unavailable() {
    let review = LimitedReview::new(slow(Duration::from_millis(3_001)), REVIEW_TIMEOUT);

    assert_eq!(
        review
            .review(&credential(), "iam-control")
            .await
            .unwrap_err(),
        TokenRejection::Unavailable
    );
    assert_eq!(REVIEW_TIMEOUT, Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn at_most_four_reviews_run_at_once() {
    let inner = slow(Duration::from_millis(100));
    let port: Arc<dyn ServiceAccountReview> = Arc::<SlowReview>::clone(&inner);
    let review = Arc::new(LimitedReview::new(port, REVIEW_TIMEOUT));
    let calls: Vec<_> = (0..10)
        .map(|_call| {
            let review = Arc::clone(&review);
            tokio::spawn(async move { review.review(&credential(), "iam-control").await })
        })
        .collect();

    for call in calls {
        assert!(call.await.unwrap().is_ok());
    }

    assert_eq!(inner.peak.load(Ordering::SeqCst), MAX_CONCURRENT_REVIEWS);
    assert_eq!(MAX_CONCURRENT_REVIEWS, 4);
}

fn settings(ca_file: Option<&str>) -> KubernetesSettings {
    KubernetesSettings {
        api_base: "https://kubernetes.default.svc".to_owned(),
        token_file: None,
        ca_file: ca_file.map(Into::into),
        watch_timeout: Duration::from_secs(30),
    }
}

#[tokio::test]
async fn a_client_is_built_only_when_accounts_are_trusted_and_must_then_be_usable() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://app@127.0.0.1:1/app")
        .unwrap();
    let off = Config::from_args(valid()).unwrap();
    let mut args = valid();
    args.service_accounts = ServiceAccountArgs {
        audience: Some("iam-control".to_owned()),
        allowlist: Some("users=system:serviceaccount:users:route-register".to_owned()),
        routes: None,
    };
    let on = Config::from_args(args).unwrap();
    let broken = settings(Some("/nonexistent/ca.crt"));

    assert!(wire(&off, &broken, &pool).unwrap().is_none());
    assert_eq!(
        wire(&on, &settings(None), &pool)
            .unwrap()
            .unwrap()
            .trust
            .audience(),
        "iam-control"
    );
    assert!(matches!(
        wire(&on, &broken, &pool).unwrap_err(),
        BootstrapError::ServiceAccounts(_)
    ));
}

#[tokio::test]
async fn a_review_is_unavailable_once_no_permit_can_be_taken() {
    let review = LimitedReview::new(slow(Duration::ZERO), REVIEW_TIMEOUT);
    review.permits.close();

    let outcome = review.review(&credential(), "iam-control").await;

    assert_eq!(outcome.unwrap_err(), TokenRejection::Unavailable);
}
