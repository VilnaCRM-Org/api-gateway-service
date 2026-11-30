//! The settings of the consumer of the User service events in `iam-control` (Story 13.5, FR-18):
//! `USER_EVENTS_TOPIC`, `USER_EVENTS_CONSUMER_GROUP` and the pod name that ends the client id.

use iam_infrastructure::KafkaSettings;

use super::{Collector, Parsed, ServeArgs, non_empty, topic_name};

/// The `USER_EVENTS_CONSUMER_GROUP` of a configuration that does not set it.
pub const DEFAULT_USER_EVENTS_CONSUMER_GROUP: &str = "iam-control-user-events";

/// The pod name of a configuration that sets no `POD_NAME`.
const DEFAULT_POD_NAME: &str = "local";

/// The longest accepted consumer group and pod name.
const MAX_NAME_CHARACTERS: usize = 249;

/// What the consumer of the User service events is configured with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEventsSettings {
    /// `USER_EVENTS_TOPIC`: the topic that the User service publishes its events to.
    pub topic: String,
    /// `USER_EVENTS_CONSUMER_GROUP`: the consumer group of every `iam-control` replica.
    pub group: String,
    /// `iam-control-user-events-<POD_NAME>`: the client id of this replica.
    pub client_id: String,
}

/// `USER_EVENTS_TOPIC` (unset starts no consumer), `USER_EVENTS_CONSUMER_GROUP` (default
/// `iam-control-user-events`) and `POD_NAME` (default `local`), which ends the client id.
///
/// The topic must differ from `POLICY_TOPIC` and `EVENTS_TOPIC`, which IAM produces itself.
/// [`Consumer::Off`] is a configuration without a consumer; `None` means that a problem was
/// reported.
pub(super) fn user_events_settings(
    collector: &mut Collector,
    args: &ServeArgs,
    kafka: Option<&KafkaSettings>,
) -> Option<Consumer> {
    let raw = &args.user_events;
    let Some(topic) = raw.topic.as_deref() else {
        return Some(Consumer::Off);
    };
    let topic = collector.collect("USER_EVENTS_TOPIC", topic_name(Some(topic), ""));
    let topic = topic.filter(|topic| differs_from_iam_topics(collector, topic, kafka));
    let group = collector.collect(
        "USER_EVENTS_CONSUMER_GROUP",
        group_name(raw.consumer_group.as_deref()),
    );
    let pod = collector.collect("POD_NAME", pod_name(raw.client_suffix.as_deref()));
    Some(Consumer::On(UserEventsSettings {
        topic: topic?,
        group: group?,
        client_id: format!("iam-control-user-events-{}", pod?),
    }))
}

/// Whether a consumer of the User service events is configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Consumer {
    /// `USER_EVENTS_TOPIC` is unset.
    Off,
    /// The consumer and what it is configured with.
    On(UserEventsSettings),
}

impl Consumer {
    /// The settings of the consumer, none when it is off.
    pub(super) fn into_settings(self) -> Option<UserEventsSettings> {
        match self {
            Self::Off => None,
            Self::On(settings) => Some(settings),
        }
    }
}

/// Records a problem when `topic` is one of the topics that IAM produces; `true` when it is not.
fn differs_from_iam_topics(
    collector: &mut Collector,
    topic: &str,
    kafka: Option<&KafkaSettings>,
) -> bool {
    let own = kafka.is_some_and(|kafka| topic == kafka.policy_topic || topic == kafka.events_topic);
    if own {
        collector.reject::<()>(
            "USER_EVENTS_TOPIC",
            "must differ from POLICY_TOPIC and EVENTS_TOPIC",
        );
    }
    !own
}

/// `USER_EVENTS_CONSUMER_GROUP`: 1 to 249 letters, digits, `.`, `_` and `-`.
fn group_name(raw: Option<&str>) -> Parsed<String> {
    let name = non_empty(raw, DEFAULT_USER_EVENTS_CONSUMER_GROUP)?;
    if is_name(&name) {
        Ok(name)
    } else {
        Err("must be a consumer group of at most 249 letters, digits, '.', '_' and '-'".to_owned())
    }
}

/// `POD_NAME`: 1 to 249 letters, digits, `.`, `_` and `-`.
fn pod_name(raw: Option<&str>) -> Parsed<String> {
    let name = non_empty(raw, DEFAULT_POD_NAME)?;
    if is_name(&name) {
        Ok(name)
    } else {
        Err("must be a pod name of at most 249 letters, digits, '.', '_' and '-'".to_owned())
    }
}

fn is_name(name: &str) -> bool {
    name.len() <= MAX_NAME_CHARACTERS
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

#[cfg(test)]
mod tests;
