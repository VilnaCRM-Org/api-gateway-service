//! The faults of the outbox relay and of the broker behind it (Story 16.3): a broker that cannot
//! be reached, a misconfigured or second-partition topic, a zombie relay, an acknowledgement that
//! stops short and a relay that stalls. Each one leaves the gateway serving the policy it
//! acknowledged, publishes nothing that the broker did not acknowledge and loses no row.

use axum::http::StatusCode;
use iam_domain::Violation;
use test_support::outbox_store::FakeOutboxStore;
use test_support::policy_log_producer::{Answer, FakePolicyLogProducer};
use test_support::topic_inspector::FakeTopicInspector;

use super::super::{GOOD, OTHER, gateway, request, send};
use crate::fault_support::{Rig, outbox_row};

/// The gateway decides from its acknowledged snapshot: the subject with the key is forwarded, the
/// one without it is refused.
async fn gateway_still_decides() {
    let gateway = gateway();

    let allowed = send(&gateway, request("/api/users/1", Some(GOOD))).await;
    let refused = send(&gateway, request("/api/users/1", Some(OTHER))).await;

    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
}

fn rig_with(producer: FakePolicyLogProducer, inspector: FakeTopicInspector) -> Rig {
    Rig::new(
        FakeOutboxStore::new().with_rows(vec![outbox_row(1), outbox_row(2), outbox_row(3)]),
        producer,
        inspector,
    )
}

#[tokio::test]
async fn an_unreachable_broker_stalls_the_relay_loses_no_row_and_the_gateway_keeps_deciding() {
    let rig = rig_with(
        FakePolicyLogProducer::new(
            &[Answer::Unavailable, Answer::Unavailable],
            Answer::Acknowledge,
        ),
        FakeTopicInspector::passing(),
    );

    let first = rig.batch().await;
    let second = rig.batch().await;
    gateway_still_decides().await;
    let stalled_rows = rig.store.unpublished();
    let recovered = rig.batch().await;

    assert!(first.is_err());
    assert!(second.is_err());
    assert_eq!(stalled_rows, 3);
    assert!(recovered.is_ok());
    assert_eq!(rig.store.unpublished(), 0);
    let offsets: Vec<i64> = rig
        .store
        .published()
        .iter()
        .map(|(row, _epoch)| row.offset)
        .collect();
    assert_eq!(offsets.len(), 3);
    assert!(
        offsets.windows(2).all(|pair| pair[0] < pair[1]),
        "{offsets:?}"
    );
}

#[tokio::test]
async fn a_misconfigured_topic_or_a_second_partition_publishes_nothing_and_marks_nothing() {
    for (setting, expected, actual) in [
        ("partitions", "1", "2"),
        ("cleanup.policy", "compact", "delete"),
    ] {
        let rig = rig_with(
            FakePolicyLogProducer::acknowledging(),
            FakeTopicInspector::failing(vec![Violation::new(setting, expected, actual)]),
        );

        let batch = rig.batch().await;

        assert!(batch.is_ok(), "{setting}");
        assert_eq!(rig.producer.batches().len(), 0, "{setting}");
        assert_eq!(rig.store.published().len(), 0, "{setting}");
        assert_eq!(rig.store.unpublished(), 3, "{setting}");
    }
    gateway_still_decides().await;
}

#[tokio::test]
async fn a_cluster_that_cannot_be_inspected_fails_the_batch_and_marks_nothing() {
    let rig = rig_with(
        FakePolicyLogProducer::acknowledging(),
        FakeTopicInspector::unreachable(),
    );

    let batch = rig.batch().await;

    assert!(batch.is_err());
    assert_eq!(rig.producer.batches().len(), 0);
    assert_eq!(rig.store.published().len(), 0);
    assert_eq!(rig.store.unpublished(), 3);
}

#[tokio::test]
async fn a_zombie_relay_is_fenced_marks_nothing_and_the_next_batch_takes_the_relay_over() {
    let rig = rig_with(
        FakePolicyLogProducer::new(&[Answer::Fenced], Answer::Acknowledge),
        FakeTopicInspector::passing(),
    );

    let zombie = rig.batch().await;
    let marked_by_the_zombie = rig.store.published().len();
    let next = rig.batch().await;

    assert!(zombie.is_err());
    assert_eq!(marked_by_the_zombie, 0);
    assert!(next.is_ok());
    assert_eq!(rig.store.takeovers(), 2);
    assert_eq!(rig.store.unpublished(), 0);
}

#[tokio::test]
async fn a_batch_acknowledged_in_part_marks_nothing_and_is_sent_again_whole() {
    let rig = rig_with(
        FakePolicyLogProducer::new(&[Answer::Short], Answer::Acknowledge),
        FakeTopicInspector::passing(),
    );

    let short = rig.batch().await;
    let marked_after_short = rig.store.published().len();
    let again = rig.batch().await;

    assert!(short.is_err());
    assert_eq!(marked_after_short, 0);
    assert!(again.is_ok());
    let batches = rig.producer.batches();
    assert_eq!(batches.len(), 2);
    let keys = |index: usize| -> Vec<String> {
        batches
            .get(index)
            .map(|records| records.iter().map(|record| record.key.clone()).collect())
            .unwrap_or_default()
    };
    assert_eq!(keys(0), keys(1), "the duplicates are the same records");
    assert_eq!(rig.store.unpublished(), 0);
}
