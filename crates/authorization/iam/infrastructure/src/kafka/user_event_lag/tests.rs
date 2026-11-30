use std::time::Duration;

use iam_domain::UserEventLagReader as _;

use super::IdleUserEventLag;

#[tokio::test]
async fn an_unconfigured_consumer_is_never_behind() {
    assert_eq!(IdleUserEventLag.lag().await.unwrap(), Duration::ZERO);
}
