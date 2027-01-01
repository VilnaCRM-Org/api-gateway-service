use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use iam_domain::{ConfigGates, UserEventRecord, UserEventSource as _};
use krafka::KrafkaError;
use krafka::consumer::ConsumerRecord;
use shared_domain::Clock;
use test_support::clock::FixedClock;
use test_support::log::LogRecorder;

use super::{
    KrafkaUserEventSource, UserEventSettings, record_of, report_close, settle, source_error,
};
use crate::kafka::settings::{KafkaSecurity, KafkaSettings};

fn kafka() -> KafkaSettings {
    KafkaSettings {
        bootstrap_servers: "127.0.0.1:1".to_owned(),
        security: KafkaSecurity::Plaintext,
        client_id: "iam-control".to_owned(),
        connect_timeout: Duration::from_millis(50),
        request_timeout: Duration::from_millis(100),
        retry_delay: Duration::from_millis(10),
        gates: ConfigGates::Relaxed,
        policy_topic: "iam.policy.state.v1".to_owned(),
        events_topic: "iam.events.v1".to_owned(),
    }
}

fn events() -> UserEventSettings {
    UserEventSettings {
        topic: "user.events.v1".to_owned(),
        group: "iam-control-user-events".to_owned(),
        client_id: "iam-control-user-events-iam-0".to_owned(),
    }
}

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .unwrap()
}

fn clock() -> Arc<dyn Clock> {
    Arc::new(FixedClock::at(now()))
}

fn record_of_now(record: &ConsumerRecord) -> UserEventRecord {
    record_of(record, now())
}

fn consumed(value: Option<&str>) -> ConsumerRecord {
    ConsumerRecord::new(
        "user.events.v1",
        2,
        41,
        Some(Bytes::from_static(b"3d9b7c1e-5a2f-4e8d-b6c0-9f1e2d3c4b5a")),
        value.map(|value| Bytes::from(value.to_owned())),
    )
}

#[test]
fn a_consumed_record_is_decoded_with_the_position_it_was_read_at() {
    let record = record_of_now(&consumed(Some(
        r#"{"id":"0190f2a8-7b3c-7d4e-8f10-1234567890ad","type":"user.renamed"}"#,
    )));

    let UserEventRecord::Unknown { position, .. } = record else {
        panic!("an event of an unknown type");
    };
    assert_eq!(position.topic, "user.events.v1");
    assert_eq!(position.partition, 2);
    assert_eq!(position.offset, 41);
}

#[test]
fn a_record_without_a_value_is_reported_as_a_dead_letter_and_not_as_an_error() {
    let record = record_of_now(&consumed(None));

    assert!(matches!(record, UserEventRecord::Undecodable { .. }));
}

#[test]
fn the_source_connects_under_the_client_id_of_the_events() {
    let source = KrafkaUserEventSource::new(&kafka(), events(), clock());

    assert_eq!(source.kafka.client_id, "iam-control-user-events-iam-0");
    assert_eq!(source.kafka.bootstrap_servers, "127.0.0.1:1");
    let shown = format!("{source:?}");
    assert!(shown.contains("user.events.v1") && shown.contains("iam-control-user-events"));
    drop(source);
}

#[tokio::test]
async fn committing_before_anything_was_polled_commits_nothing_and_succeeds() {
    let source = KrafkaUserEventSource::new(&kafka(), events(), clock());

    assert!(source.commit().await.is_ok());
    drop(source);
}

#[tokio::test]
async fn a_broker_that_cannot_be_reached_fails_the_poll() {
    let source = KrafkaUserEventSource::new(&kafka(), events(), clock());

    assert!(source.poll().await.is_err());
    drop(source);
}

#[tokio::test]
async fn closing_a_source_that_never_opened_a_consumer_does_nothing() {
    let source = KrafkaUserEventSource::new(&kafka(), events(), clock());

    source.close().await;

    assert!(source.commit().await.is_ok());
    drop(source);
}

#[test]
fn a_poll_that_returned_records_decodes_them_and_a_retriable_error_delivers_nothing() {
    let delivered = settle(Ok(vec![consumed(None)]), now()).unwrap();

    assert!(matches!(
        delivered.as_slice(),
        [UserEventRecord::Undecodable { .. }]
    ));
    assert_eq!(
        settle(Err(KrafkaError::timeout("poll")), now()).unwrap(),
        Vec::<UserEventRecord>::new()
    );
}

#[test]
fn any_other_error_of_a_poll_is_passed_on() {
    let error = settle(Err(KrafkaError::config("not a group")), now()).unwrap_err();

    assert!(matches!(error, KrafkaError::Config { .. }));
}

#[test]
fn a_consumer_that_did_not_close_cleanly_is_logged_and_one_that_did_is_not() {
    let (log, _guard) = LogRecorder::install();

    report_close(Err(KrafkaError::timeout("consumer close")));
    report_close(Ok(()));

    assert_eq!(
        log.entries(),
        [
            "WARN the reader of the user events did not close cleanly operation=kafka.close \
             dependency=message_broker error.kind=other error=operation timed out: consumer close"
        ]
    );
}

#[test]
fn an_error_of_the_broker_client_is_the_error_of_the_source() {
    let error = source_error(KrafkaError::config("not a group"));

    assert!(error.to_string().contains("not a group"), "{error}");
}

#[tokio::test]
async fn a_failed_poll_releases_the_consumer_and_a_good_one_does_not() {
    let source = KrafkaUserEventSource::new(&kafka(), events(), clock());

    source.release_after(true).await;
    source.release_after(false).await;

    assert!(source.commit().await.is_ok());
    drop(source);
}
