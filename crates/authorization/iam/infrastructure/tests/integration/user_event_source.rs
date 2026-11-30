//! `KrafkaUserEventSource` against the compose broker `kafka` (Story 13.5): both envelopes of the
//! User service, an event of an unknown type and a record that cannot be decoded, which never block
//! the partition, and the redelivery of records that a member read but did not commit.

use std::sync::Arc;
use std::time::Duration;

use iam_domain::{ConfigGates, UserEventRecord, UserEventSource as _, UserRevocationKind};
use iam_infrastructure::{KafkaSecurity, KafkaSettings, KrafkaUserEventSource, UserEventSettings};
use krafka::admin::{CreateTopicsOptions, NewTopic};
use krafka::{Kafka, Record};
use shared_domain::UuidGenerator as _;
use shared_infrastructure::clock::SystemClock;
use shared_infrastructure::id::UuidV7Generator;

/// How long a test waits for records to arrive.
const DEADLINE: Duration = Duration::from_secs(60);

const USER: &str = "3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a";

#[expect(
    clippy::disallowed_methods,
    reason = "the test stack is described by the environment"
)]
fn stack_variable(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set; run the tests through `make`"))
}

fn kafka_settings() -> KafkaSettings {
    KafkaSettings {
        bootstrap_servers: stack_variable("KAFKA_BOOTSTRAP_SERVERS"),
        security: KafkaSecurity::Plaintext,
        client_id: "iam-user-events-integration-test".to_owned(),
        connect_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_secs(5),
        retry_delay: Duration::from_millis(100),
        gates: ConfigGates::Relaxed,
        policy_topic: "unused-policy-topic".to_owned(),
        events_topic: "unused-events-topic".to_owned(),
    }
}

fn unique(label: &str) -> String {
    format!("iam-it-{label}-{}", UuidV7Generator.generate())
}

async fn create_topic(topic: &str) {
    let kafka = Kafka::builder(stack_variable("KAFKA_BOOTSTRAP_SERVERS"))
        .client_id("iam-user-events-integration-test-admin")
        .connect()
        .await
        .unwrap();
    let results = kafka
        .admin()
        .create_topics(
            [NewTopic::new(topic, 1, 1).unwrap()],
            CreateTopicsOptions::default(),
        )
        .await
        .unwrap();
    drop(kafka);
    assert!(matches!(results.get(topic), Some(Ok(()))), "{results:?}");
}

async fn produce(topic: &str, values: &[String]) {
    let kafka = Kafka::builder(stack_variable("KAFKA_BOOTSTRAP_SERVERS"))
        .client_id("iam-user-events-integration-test-producer")
        .connect()
        .await
        .unwrap();
    let producer = kafka.producer().build().await.unwrap();
    for value in values {
        let _metadata = producer
            .send(Record::new(topic.to_owned(), value.clone()))
            .await
            .unwrap();
    }
    producer.flush().await.unwrap();
    drop(producer);
}

fn source(topic: &str, group: &str) -> KrafkaUserEventSource {
    KrafkaUserEventSource::new(
        &kafka_settings(),
        UserEventSettings {
            topic: topic.to_owned(),
            group: group.to_owned(),
            client_id: format!("iam-control-user-events-{}", UuidV7Generator.generate()),
        },
        Arc::new(SystemClock),
    )
}

/// Polls until `count` records arrived or the deadline passed.
async fn poll_records(source: &KrafkaUserEventSource, count: usize) -> Vec<UserEventRecord> {
    let started = tokio::time::Instant::now();
    let mut records = Vec::new();
    while records.len() < count && started.elapsed() < DEADLINE {
        if let Ok(polled) = source.poll().await {
            records.extend(polled);
        }
    }
    records
}

fn neutral(id: &str, event_type: &str, data: &str) -> String {
    format!(
        r#"{{"id":"{id}","type":"{event_type}","occurredAt":"2026-11-28T10:00:00Z","data":{data}}}"#
    )
}

fn messenger(id: &str, class: &str, body: &str) -> String {
    format!(
        r#"{{"eventClass":"{class}","eventId":"{id}","occurredOn":"2026-11-28T10:00:00+00:00","body":{body}}}"#
    )
}

fn id(last: u8) -> String {
    format!("0190f2a8-7b3c-7d4e-8f10-12345678900{last}")
}

#[tokio::test]
async fn both_envelopes_decode_and_a_bad_record_does_not_block_the_partition() {
    let topic = unique("user-events");
    create_topic(&topic).await;
    produce(
        &topic,
        &[
            neutral(
                &id(1),
                "user.session.revoked",
                &format!(r#"{{"userId":"{USER}","sessionId":"sid-1"}}"#),
            ),
            messenger(
                &id(2),
                "App\\\\User\\\\Domain\\\\Event\\\\UserDeletedEvent",
                &format!(r#"{{"userId":"{USER}"}}"#),
            ),
            neutral(&id(3), "user.renamed", "{}"),
            "this is not json".to_owned(),
            neutral(
                &id(4),
                "user.all_sessions_revoked",
                &format!(r#"{{"userId":"{USER}"}}"#),
            ),
        ],
    )
    .await;
    let source = source(&topic, &unique("group"));

    let records = poll_records(&source, 5).await;
    source.close().await;
    drop(source);

    assert_eq!(records.len(), 5);
    assert!(matches!(
        records.first(),
        Some(UserEventRecord::Revocation { event, .. })
            if matches!(event.kind, UserRevocationKind::SessionRevoked { .. })
    ));
    assert!(matches!(
        records.get(1),
        Some(UserEventRecord::Revocation { event, .. })
            if event.kind == UserRevocationKind::UserDeleted
    ));
    assert!(matches!(
        records.get(2),
        Some(UserEventRecord::Unknown { .. })
    ));
    assert!(matches!(
        records.get(3),
        Some(UserEventRecord::Undecodable { .. })
    ));
    assert!(matches!(
        records.get(4),
        Some(UserEventRecord::Revocation { event, .. })
            if event.kind == UserRevocationKind::AllSessionsRevoked
    ));
    let offsets: Vec<i64> = records
        .iter()
        .map(|record| record.position().offset)
        .collect();
    assert!(offsets.windows(2).all(|pair| pair[0] < pair[1]));
}

#[tokio::test]
async fn records_that_were_not_committed_come_again_and_committed_ones_do_not() {
    let topic = unique("user-events");
    let group = unique("group");
    create_topic(&topic).await;
    produce(
        &topic,
        &[
            neutral(&id(1), "user.deleted", &format!(r#"{{"userId":"{USER}"}}"#)),
            neutral(&id(2), "user.deleted", &format!(r#"{{"userId":"{USER}"}}"#)),
        ],
    )
    .await;

    let first = source(&topic, &group);
    let delivered = poll_records(&first, 2).await;
    first.close().await;
    drop(first);
    let again = source(&topic, &group);
    let redelivered = poll_records(&again, 2).await;
    again.commit().await.unwrap();
    again.close().await;
    drop(again);
    let committed = source(&topic, &group);
    let nothing = poll_records_for(&committed, Duration::from_secs(5)).await;
    committed.close().await;
    drop(committed);

    assert_eq!(delivered.len(), 2);
    assert_eq!(redelivered, delivered);
    assert_eq!(nothing, Vec::<UserEventRecord>::new());
}

/// Polls for `span` and returns what arrived.
async fn poll_records_for(source: &KrafkaUserEventSource, span: Duration) -> Vec<UserEventRecord> {
    let started = tokio::time::Instant::now();
    let mut records = Vec::new();
    while started.elapsed() < span {
        if let Ok(polled) = source.poll().await {
            records.extend(polled);
        }
    }
    records
}
