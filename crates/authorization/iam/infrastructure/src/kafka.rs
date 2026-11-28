//! Kafka adapters of the IAM context: the settings of the control-plane connection and the
//! inspector that checks the configuration and the ACLs of the state topic (FR-72).

pub mod cluster;
pub mod krafka_cluster;
pub mod policy_log_probe;
pub mod policy_log_producer;
pub mod policy_log_tail;
pub mod settings;
pub mod topic_inspector;
pub mod user_event_lag;
pub mod user_event_source;
mod user_event_wire;

pub use policy_log_probe::KrafkaPolicyLogProbe;
pub use policy_log_producer::{KrafkaPolicyLogProducer, RelayMode};
pub use policy_log_tail::KrafkaPolicyLogTail;
pub use settings::{
    BOOTSTRAP_PRINCIPAL, KafkaSecret, KafkaSecurity, KafkaSettings, ProbeCredentials, SaslMechanism,
};
pub use topic_inspector::KrafkaTopicInspector;
pub use user_event_lag::IdleUserEventLag;
pub use user_event_source::{KrafkaUserEventSource, UserEventSettings};
