//! A stalled relay (Story 16.3, NFR-15): administrative writes keep committing and answer 202
//! `committed_pending_propagation`, nothing of them is lost, and the relay publishes them in order
//! once it recovers.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use iam_application::OutboxRelayPorts;
use iam_infrastructure::PgOutboxStore;
use sqlx::PgPool;
use test_support::clock::ManualClock;
use test_support::policy_log_producer::FakePolicyLogProducer;
use test_support::topic_inspector::FakeTopicInspector;

use super::{CREATED_ASSIGNMENTS, NOW, app, assignment_of, at, count, create_role, send, tick};
use crate::authentication::test_keys::{TestKey, service_claims};
use crate::fault_support::{NullBatch, relay_over};
use iam_application::SingletonWork as _;

const UNPUBLISHED: &str = "SELECT count(*) FROM iam_outbox WHERE published_at IS NULL";

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn writes_committed_while_the_relay_was_stalled_are_published_after_it_recovers(
    pool: PgPool,
) {
    let key = TestKey::generate();
    let clock = Arc::new(ManualClock::at(at(NOW)));
    let app = app(&pool, "fault-stalled-relay", &key, &clock).await;
    let token = key.sign(&service_claims());
    let role = create_role(&app, &token).await;
    let ticker = tick(&clock);

    let write = send(
        &app,
        (Method::POST, "/api/user-roles"),
        &token,
        &[],
        &assignment_of(&role),
    )
    .await;
    ticker.abort();
    let stalled = count(&pool, UNPUBLISHED).await;
    let producer = Arc::new(FakePolicyLogProducer::acknowledging());
    let relay = relay_over(OutboxRelayPorts {
        store: Arc::new(PgOutboxStore::new(pool.clone())),
        producer: Arc::<FakePolicyLogProducer>::clone(&producer),
        inspector: Arc::new(FakeTopicInspector::passing()),
    });

    relay.run(&mut NullBatch).await.unwrap();

    assert_eq!(write.status, StatusCode::ACCEPTED);
    assert_eq!(count(&pool, CREATED_ASSIGNMENTS).await, 1);
    assert!(stalled > 0, "the write left nothing for the relay");
    assert_eq!(count(&pool, UNPUBLISHED).await, 0);
    let published: usize = producer.batches().iter().map(Vec::len).sum();
    assert!(published > 0, "the relay published nothing");
}
