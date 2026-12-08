//! The trusted documents of the fast path (ADR 0034, Story 7.3): decoded from their records into
//! the snapshot, refused when a document does not hash to its key, shared between the record and
//! the index, and covered by the derived-state check.

use std::sync::Arc;

use iam_domain::{
    CHECK_GROUPS, ClientName, ContentHasher as _, DerivedStateAudit as _, DocumentHash,
    InvalidStateRecord, LogEpoch, PolicyDigestValue, PolicyState, StateKey, TrustedDocumentState,
};

use super::support::{Edit, Rig, version};
use super::{ApplyOutcome, RawEntry, SnapshotBuildError};
use crate::content_hasher::Sha256ContentHasher;
use crate::policy_snapshot::fnv::SHARD_COUNT;

const ME: &str = "query Me { me { id } }";
const ROLES: &str = "query Roles { roles { name } }";

fn hash_of(document: &str) -> DocumentHash {
    DocumentHash::from(Sha256ContentHasher.hash(document.as_bytes()))
}

fn key(document: &str) -> StateKey {
    StateKey::TrustedDocument(hash_of(document))
}

fn state(document: &str) -> TrustedDocumentState {
    TrustedDocumentState {
        hash: hash_of(document),
        client_name: ClientName::new("web").unwrap(),
        document: Arc::from(document),
    }
}

fn registered(document: &str) -> Edit {
    (
        key(document),
        Some(PolicyState::TrustedDocument(state(document))),
    )
}

fn removed(document: &str) -> Edit {
    (key(document), None)
}

fn audit_all(rig: &mut Rig) -> Result<usize, iam_domain::DerivedMismatch> {
    (0..CHECK_GROUPS).try_fold(0_usize, |total, group| {
        rig.builder
            .audit_group(group)
            .map(|checked| total.saturating_add(checked))
    })
}

#[test]
fn a_registered_document_is_resolved_by_its_hash_and_a_tombstone_removes_it() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME), registered(ROLES)]);
    rig.builder.flush();
    let snapshot = rig.snapshot();
    assert_eq!(snapshot.trusted_document(&hash_of(ME)), Some(ME));
    assert_eq!(snapshot.trusted_document(&hash_of(ROLES)), Some(ROLES));
    assert_eq!(snapshot.trusted_document(&hash_of("{ other }")), None);

    rig.apply(vec![removed(ME)]);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert_eq!(snapshot.trusted_document(&hash_of(ME)), None);
    assert_eq!(snapshot.trusted_document(&hash_of(ROLES)), Some(ROLES));
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn every_applied_document_is_listed_with_its_hash_in_hash_order() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME), registered(ROLES)]);
    rig.builder.flush();
    let mut expected = vec![(hash_of(ME), ME), (hash_of(ROLES), ROLES)];
    expected.sort();

    let snapshot = rig.snapshot();
    let listed: Vec<(DocumentHash, &str)> = snapshot
        .trusted_documents()
        .into_iter()
        .map(|(hash, document)| (hash.clone(), document))
        .collect();

    assert_eq!(listed, expected);
}

#[test]
fn the_index_shares_the_text_of_the_record_so_a_document_is_held_once() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME)]);

    let working = &rig.builder.working;
    let PolicyState::TrustedDocument(record) = &working.shards.get(&key(ME)).unwrap().state else {
        panic!("a trusted document record");
    };
    let indexed = working.trusted_documents.get(&hash_of(ME)).unwrap();
    assert!(Arc::ptr_eq(&record.document, indexed));
    assert!(working.accounted_bytes() >= ME.len());
}

#[test]
fn a_document_that_does_not_hash_to_its_key_rejects_the_version() {
    let mut rig = Rig::new();
    let mut records = rig.write(vec![registered(ME)]);
    let record = records
        .iter_mut()
        .find(|record| matches!(record.key, StateKey::TrustedDocument(_)))
        .unwrap();
    let tampered = record.payload.as_deref().unwrap().replace("Me {", "You {");
    record.payload = Some(tampered);

    let outcome = rig.offer_all(records);

    assert_eq!(
        outcome,
        ApplyOutcome::Rejected(SnapshotBuildError::InvalidRecord(
            InvalidStateRecord::TrustedDocumentDigest
        ))
    );
    assert_eq!(rig.builder.applied_version(), version(0));
    assert_eq!(
        InvalidStateRecord::TrustedDocumentDigest.to_string(),
        "The document of a trusted-document record does not match its hash."
    );
}

#[test]
fn a_rebuilt_snapshot_holds_the_documents_with_the_derived_hash_of_incremental_apply() {
    let edits = vec![registered(ME), registered(ROLES)];
    let mut incremental = Rig::new();
    incremental.apply(edits.clone());
    incremental.builder.flush();
    let mut rebuilt = Rig::new();
    let entries: Vec<RawEntry> = edits
        .iter()
        .map(|(key, state)| RawEntry {
            key: key.clone(),
            version: version(1),
            payload: rebuilt.encode(state.as_ref().unwrap()),
        })
        .collect();

    rebuilt
        .builder
        .rebuild(&entries, version(1), LogEpoch::new(1).unwrap())
        .unwrap();

    let snapshot = rebuilt.snapshot();
    assert_eq!(snapshot.trusted_document(&hash_of(ROLES)), Some(ROLES));
    assert_eq!(
        snapshot.derived_hash(),
        incremental.snapshot().derived_hash()
    );
    assert_ne!(snapshot.derived_hash(), PolicyDigestValue::ZERO);
    assert_eq!(audit_all(&mut rebuilt), Ok(SHARD_COUNT));
}

#[test]
fn a_rebuild_with_a_tampered_document_is_refused() {
    let mut rig = Rig::new();
    let (key, state) = registered(ME);
    let payload = rig.encode(state.as_ref().unwrap()).replace("Me {", "You {");
    let entries = [RawEntry {
        key,
        version: version(1),
        payload,
    }];

    let error = rig
        .builder
        .rebuild(&entries, version(1), LogEpoch::new(1).unwrap())
        .unwrap_err();

    assert_eq!(
        error,
        SnapshotBuildError::InvalidRecord(InvalidStateRecord::TrustedDocumentDigest)
    );
}

#[test]
fn the_derived_state_check_finds_an_index_entry_that_is_not_the_text_of_its_record() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME)]);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    Arc::make_mut(&mut rig.builder.working.trusted_documents).insert(hash_of(ME), Arc::from(ME));

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn the_derived_state_check_finds_an_index_entry_whose_record_is_gone() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME)]);
    let documents = Arc::clone(&rig.builder.working.trusted_documents);
    rig.apply(vec![removed(ME)]);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    rig.builder.working.trusted_documents = documents;

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn the_derived_state_check_finds_an_index_entry_whose_key_holds_another_state() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME)]);
    let mut entry = rig.builder.working.shards.get(&key(ME)).unwrap().clone();
    entry.state = PolicyState::Head(iam_domain::PolicyHead {
        version: version(1),
        digest: PolicyDigestValue::ZERO,
    });

    rig.builder.working.shards.insert(key(ME), entry);

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn the_derived_state_check_finds_a_record_missing_from_the_index() {
    let mut rig = Rig::new();
    rig.apply(vec![registered(ME)]);

    Arc::make_mut(&mut rig.builder.working.trusted_documents).clear();

    assert!(audit_all(&mut rig).is_err());
}
