use std::time::Duration;

use shared_infrastructure::persistence::connect_lazy;
use test_support::access_token::DEVELOPMENT_PUBLIC_KEYS_FILE;

use super::{UserEventAdapters, with_lag};
use crate::bootstrap::{PropagationAdapters, sync_fence};
use crate::cli::{KafkaArgs, ServeArgs, UserEventsArgs};
use crate::config::Config;

fn config(user_events: UserEventsArgs) -> Config {
    let mut args = ServeArgs {
        app_env: Some("test".to_owned()),
        aws_region: Some("us-east-1".to_owned()),
        user_events,
        ..ServeArgs::default()
    };
    args.database.url = Some("postgres://app:unused@127.0.0.1:1/app".to_owned());
    args.access_log_query.loki_query_url = Some("http://127.0.0.1:1".to_owned());
    args.tokens.public_keys_file = Some(DEVELOPMENT_PUBLIC_KEYS_FILE.to_owned());
    args.kafka = KafkaArgs {
        bootstrap_servers: Some("127.0.0.1:1".to_owned()),
        sasl_username: Some("iam-control".to_owned()),
        sasl_password: Some("unused".to_owned()),
        ..KafkaArgs::default()
    };
    Config::from_args(args).unwrap()
}

fn with_topic() -> UserEventsArgs {
    UserEventsArgs {
        topic: Some("user.events.v1".to_owned()),
        consumer_group: None,
        client_suffix: Some("iam-control-0".to_owned()),
    }
}

#[test]
fn without_a_topic_no_consumer_is_wired() {
    let config = config(UserEventsArgs::default());

    assert!(UserEventAdapters::connect(&config).is_none());
}

#[test]
fn with_a_topic_the_consumer_takes_the_skew_and_the_publish_wait_of_the_configuration() {
    let config = config(with_topic());

    let adapters = UserEventAdapters::connect(&config).unwrap();

    assert_eq!(adapters.clock_skew, config.tokens.jwt.lifetime.clock_skew());
    assert_eq!(
        adapters.settings.publish_wait,
        config.relay.publish_wait_timeout
    );
    assert!(adapters.settings.retry_delay > Duration::ZERO);
    assert!(format!("{:?}", adapters.source).contains("iam-control-user-events"));
}

#[tokio::test]
async fn the_policy_status_reads_the_lag_of_the_consumer_when_one_is_wired() {
    let config = config(with_topic());
    let pool = connect_lazy(&config.database).unwrap();
    let fence = sync_fence::coordinator(&config).unwrap();
    let adapters = UserEventAdapters::connect(&config).unwrap();
    adapters.lag.record(Duration::from_secs(3));

    let propagation = with_lag(PropagationAdapters::connect(&fence, &pool), Some(&adapters));

    assert_eq!(
        propagation.user_events.lag().await.unwrap(),
        Duration::from_secs(3)
    );
}

#[tokio::test]
async fn the_policy_status_reads_an_idle_consumer_when_none_is_wired() {
    let config = config(UserEventsArgs::default());
    let pool = connect_lazy(&config.database).unwrap();
    let fence = sync_fence::coordinator(&config).unwrap();

    let propagation = with_lag(PropagationAdapters::connect(&fence, &pool), None);

    assert_eq!(propagation.user_events.lag().await.unwrap(), Duration::ZERO);
}
