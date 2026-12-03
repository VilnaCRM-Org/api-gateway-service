use std::time::{Duration, SystemTime};

use iam_domain::{
    LogEpoch, OutboxKind, OutboxRow, OutboxStore as _, PolicyVersion, PublishedRow, RelayEpoch,
    RepositoryError,
};
use shared_domain::Uuid;

use super::{Failing, FakeOutboxStore};
use crate::block_on;

fn row(id: &str) -> OutboxRow {
    OutboxRow {
        id: Uuid::parse(id).unwrap(),
        kind: OutboxKind::Event,
        topic: "iam.events.v1".to_owned(),
        record_key: "key".to_owned(),
        payload: Some("{}".to_owned()),
        policy_version: PolicyVersion::new(1).unwrap(),
        seq: None,
        count: None,
        digest_after: None,
        log_epoch: LogEpoch::new(0).unwrap(),
        event_type: Some("iam.role.created".to_owned()),
    }
}

const FIRST: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890a1";
const SECOND: &str = "0190f2a8-7b3c-7d4e-8f10-1234567890a2";

fn epoch(value: i64) -> RelayEpoch {
    RelayEpoch::new(value).unwrap()
}

#[test]
fn claims_at_most_the_limit_in_order() {
    let store = FakeOutboxStore::default().with_rows(vec![row(FIRST), row(SECOND)]);

    let claimed = block_on(store.claim_unpublished(1)).unwrap();

    assert_eq!(claimed, vec![row(FIRST)]);
}

#[test]
fn marking_published_removes_the_rows_and_records_the_epoch() {
    let store = FakeOutboxStore::new()
        .with_rows(vec![row(FIRST)])
        .with_epoch(3);
    let published = PublishedRow {
        id: row(FIRST).id,
        offset: 4,
    };

    block_on(store.mark_published(&[published], epoch(3), SystemTime::UNIX_EPOCH)).unwrap();

    assert_eq!(store.unpublished(), 0);
    assert_eq!(store.published(), vec![(published, epoch(3))]);
}

#[test]
fn marking_under_a_stale_epoch_is_a_conflict() {
    let store = FakeOutboxStore::new().with_rows(vec![row(FIRST)]);
    store.another_relay_takes_over();

    let marked = block_on(store.mark_published(&[], epoch(0), SystemTime::UNIX_EPOCH));

    assert!(matches!(marked, Err(RepositoryError::Conflict)));
}

#[test]
fn a_takeover_increments_the_epoch_and_hands_over_the_republished_rows() {
    let store = FakeOutboxStore::new().with_republish(vec![row(SECOND)]);

    let takeover = block_on(store.take_over_relay()).unwrap();

    assert_eq!(takeover.epoch, epoch(1));
    assert_eq!(takeover.republish, vec![row(SECOND)]);
    assert_eq!(store.takeovers(), 1);
    assert_eq!(store.epoch(), 1);
    assert_eq!(block_on(store.current_relay_epoch()).unwrap(), epoch(1));
}

#[test]
fn deletions_record_their_cut_off() {
    let store = FakeOutboxStore::new();
    let cutoff = SystemTime::UNIX_EPOCH + Duration::from_secs(9);

    let deleted = block_on(store.delete_published_before(cutoff, 10)).unwrap();

    assert_eq!(deleted, 0);
    assert_eq!(store.deleted_before(), vec![cutoff]);
}

#[test]
fn stale_rows_are_deleted_a_chunk_at_a_time() {
    let store = FakeOutboxStore::new().with_stale(5);

    let first = block_on(store.delete_published_before(SystemTime::UNIX_EPOCH, 3)).unwrap();
    let second = block_on(store.delete_published_before(SystemTime::UNIX_EPOCH, 3)).unwrap();

    assert_eq!((first, second), (3, 2));
    assert_eq!(store.stale(), 0);
}

#[test]
fn a_failing_operation_is_unavailable() {
    for failing in [
        Failing::Claim,
        Failing::Epoch,
        Failing::Takeover,
        Failing::Mark,
        Failing::Delete,
    ] {
        let store = FakeOutboxStore::new().failing(failing);

        let results = [
            block_on(store.claim_unpublished(1)).is_err(),
            block_on(store.current_relay_epoch()).is_err(),
            block_on(store.mark_published(&[], epoch(0), SystemTime::UNIX_EPOCH)).is_err(),
            block_on(store.take_over_relay()).is_err(),
            block_on(store.delete_published_before(SystemTime::UNIX_EPOCH, 10)).is_err(),
        ];

        assert_eq!(results.iter().filter(|failed| **failed).count(), 1);
    }
}

#[test]
fn the_oldest_unpublished_row_is_none_until_the_store_is_given_one() {
    let at = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(5))
        .unwrap();

    let none = block_on(FakeOutboxStore::new().oldest_unpublished_at()).unwrap();
    let given = block_on(
        FakeOutboxStore::new()
            .with_oldest_unpublished(at)
            .oldest_unpublished_at(),
    )
    .unwrap();

    assert_eq!(none, None);
    assert_eq!(given, Some(at));
}

#[test]
fn reading_the_oldest_unpublished_row_can_fail() {
    let store = FakeOutboxStore::new().failing(Failing::Oldest);

    assert!(block_on(store.oldest_unpublished_at()).is_err());
}

#[test]
fn the_fake_refuses_delete_statements_past_its_bound() {
    let store = FakeOutboxStore::new();
    for _ in 0..super::MAX_DELETE_STATEMENTS {
        assert_eq!(
            block_on(store.delete_published_before(SystemTime::UNIX_EPOCH, 10)).unwrap(),
            0
        );
    }

    let refused = block_on(store.delete_published_before(SystemTime::UNIX_EPOCH, 10));

    assert!(matches!(refused, Err(RepositoryError::Unavailable(_))));
    assert_eq!(store.deleted_before().len(), super::MAX_DELETE_STATEMENTS);
}
