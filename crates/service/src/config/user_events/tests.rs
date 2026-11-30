use std::time::Duration;

use iam_domain::ConfigGates;
use iam_infrastructure::{KafkaSecurity, KafkaSettings};
use rstest::rstest;

use super::{
    Consumer, DEFAULT_USER_EVENTS_CONSUMER_GROUP, UserEventsSettings, user_events_settings,
};
use crate::cli::{ServeArgs, UserEventsArgs};
use crate::config::Collector;

fn some(value: &str) -> Option<String> {
    Option::from(value.to_owned())
}

fn outcome(user_events: UserEventsArgs) -> (Option<Consumer>, Vec<String>) {
    let args = ServeArgs {
        user_events,
        ..ServeArgs::default()
    };
    let mut collector = Collector::default();
    let settings = user_events_settings(&mut collector, &args, None);
    let problems = collector
        .problems
        .iter()
        .map(|problem| format!("{}: {}", problem.variable, problem.reason))
        .collect();
    (settings, problems)
}

fn kafka() -> KafkaSettings {
    KafkaSettings {
        bootstrap_servers: "kafka:9092".to_owned(),
        security: KafkaSecurity::Plaintext,
        client_id: "iam-control".to_owned(),
        connect_timeout: Duration::from_secs(1),
        request_timeout: Duration::from_secs(2),
        retry_delay: Duration::from_millis(100),
        gates: ConfigGates::Relaxed,
        policy_topic: "iam.policy.state.v1".to_owned(),
        events_topic: "iam.events.v1".to_owned(),
    }
}

#[test]
fn without_a_topic_no_consumer_is_configured() {
    let (settings, problems) = outcome(UserEventsArgs {
        consumer_group: some("ignored"),
        client_suffix: some("pod-1"),
        ..UserEventsArgs::default()
    });

    assert_eq!(settings, Some(Consumer::Off));
    assert_eq!(problems, Vec::<String>::new());
}

#[test]
fn a_topic_alone_takes_the_default_group_and_the_default_pod_name() {
    let (settings, problems) = outcome(UserEventsArgs {
        topic: some("user.events.v1"),
        ..UserEventsArgs::default()
    });

    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(
        settings,
        Some(Consumer::On(UserEventsSettings {
            topic: "user.events.v1".to_owned(),
            group: DEFAULT_USER_EVENTS_CONSUMER_GROUP.to_owned(),
            client_id: "iam-control-user-events-local".to_owned(),
        }))
    );
}

#[test]
fn the_group_and_the_pod_name_are_taken_from_their_variables() {
    let (settings, _problems) = outcome(UserEventsArgs {
        topic: some("user.events.v1"),
        consumer_group: some("custom-group"),
        client_suffix: some("iam-control-7f9c"),
    });

    let settings = settings.unwrap().into_settings().unwrap();
    assert_eq!(settings.group, "custom-group");
    assert_eq!(
        settings.client_id,
        "iam-control-user-events-iam-control-7f9c"
    );
}

#[rstest]
#[case("")]
#[case("user events")]
#[case("..")]
#[case("user/events")]
fn a_topic_that_is_not_a_kafka_topic_name_is_refused(#[case] topic: &str) {
    let (settings, problems) = outcome(UserEventsArgs {
        topic: some(topic),
        ..UserEventsArgs::default()
    });

    assert_eq!(settings, None);
    assert_eq!(problems.len(), 1);
    assert!(problems.first().unwrap().starts_with("USER_EVENTS_TOPIC: "));
}

#[rstest]
#[case("")]
#[case("two words")]
#[case("slash/group")]
fn a_consumer_group_that_is_not_a_name_is_refused(#[case] group: &str) {
    let (settings, problems) = outcome(UserEventsArgs {
        topic: some("user.events.v1"),
        consumer_group: some(group),
        ..UserEventsArgs::default()
    });

    assert_eq!(settings, None);
    assert!(
        problems
            .first()
            .unwrap()
            .starts_with("USER_EVENTS_CONSUMER_GROUP: ")
    );
}

#[rstest]
#[case("")]
#[case("pod name")]
fn a_pod_name_that_is_not_a_name_is_refused(#[case] pod: &str) {
    let (settings, problems) = outcome(UserEventsArgs {
        topic: some("user.events.v1"),
        client_suffix: some(pod),
        ..UserEventsArgs::default()
    });

    assert_eq!(settings, None);
    assert!(problems.first().unwrap().starts_with("POD_NAME: "));
}

#[rstest]
#[case("iam.policy.state.v1")]
#[case("iam.events.v1")]
fn the_topics_that_iam_produces_are_refused(#[case] topic: &str) {
    let args = ServeArgs {
        user_events: UserEventsArgs {
            topic: some(topic),
            ..UserEventsArgs::default()
        },
        ..ServeArgs::default()
    };
    let mut collector = Collector::default();

    let settings = user_events_settings(&mut collector, &args, Some(&kafka()));

    assert_eq!(settings, None);
    assert_eq!(collector.problems.len(), 1);
    assert_eq!(
        collector.problems.first().unwrap().variable,
        "USER_EVENTS_TOPIC"
    );
}
