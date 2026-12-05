//! The active supergraph (ADR 0034, Story 3.8): decoded from its manifest and chunks into the
//! snapshot, refused when a chunk does not hash to its address or the supergraph does not hash to
//! its manifest, held once when it fits one chunk, and covered by the derived-state check.

use std::sync::Arc;

use iam_domain::{
    CHECK_GROUPS, ChunkId, ContentHasher as _, DerivedStateAudit as _, InvalidStateRecord,
    LogEpoch, MAX_SUPERGRAPH_BYTES, PolicyDigest as _, PolicyDigestValue, PolicyState,
    PublishedSupergraph, StateKey, SupergraphChunk, SupergraphLayout, SupergraphManifest,
};

use super::support::{Edit, Rig, upstream, version};
use super::{ApplyOutcome, RawEntry, SnapshotBuildError};
use crate::content_hasher::Sha256ContentHasher;
use crate::policy_snapshot::fnv::SHARD_COUNT;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

const SMALL: &str = "schema { query: Query } type Query { me: String }";

fn hash_of(text: &str) -> ChunkId {
    ChunkId::new(&Sha256ContentHasher.hash(text.as_bytes()).to_string()).unwrap()
}

/// The manifest first and then the chunks of `text` under the hash `supergraph`, in chunks of at
/// most `max` bytes.
fn layout_under(supergraph: &ChunkId, text: &str, max: usize) -> Vec<Edit> {
    SupergraphLayout::build_bounded(
        supergraph,
        text,
        (&JsonStateRecordCodec, &Sha256PolicyDigest),
        max,
    )
    .unwrap()
    .states()
    .iter()
    .map(|(key, state)| (key.clone(), Some(state.clone())))
    .collect()
}

fn layout(text: &str, max: usize) -> Vec<Edit> {
    layout_under(&hash_of(text), text, max)
}

/// A supergraph that takes several chunks of 200 bytes.
fn large() -> (String, Vec<Edit>) {
    let text = format!("type Query {{ {} }}", "field: String ".repeat(40));
    let edits = layout(&text, 200);
    assert!(edits.len() > 3);
    (text, edits)
}

/// The tombstones of the chunks among `edits`.
fn chunk_tombstones(edits: &[Edit]) -> Vec<Edit> {
    edits
        .iter()
        .skip(1)
        .map(|(key, _state)| (key.clone(), None))
        .collect()
}

fn audit_all(rig: &mut Rig) -> Result<usize, iam_domain::DerivedMismatch> {
    (0..CHECK_GROUPS).try_fold(0_usize, |total, group| {
        rig.builder
            .audit_group(group)
            .map(|checked| total.saturating_add(checked))
    })
}

fn supergraph_text(rig: &Rig) -> Option<String> {
    rig.snapshot()
        .supergraph()
        .map(|supergraph| supergraph.text.to_string())
}

#[test]
fn without_a_supergraph_record_the_snapshot_holds_no_supergraph() {
    let mut rig = Rig::new();
    rig.apply(vec![upstream(1, 8080)]);
    rig.builder.flush();

    assert_eq!(rig.snapshot().supergraph(), None);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn the_snapshot_exposes_the_text_and_the_hash_of_the_supergraph() {
    let mut rig = Rig::new();
    let (text, edits) = large();
    rig.apply(edits);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert_eq!(
        snapshot.supergraph(),
        Some(&PublishedSupergraph {
            hash: hash_of(&text),
            text: Arc::from(text.as_str()),
        })
    );
    assert!(rig.builder.working.accounted_bytes() >= text.len());
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn a_supergraph_of_one_chunk_is_held_once() {
    let mut rig = Rig::new();
    rig.apply(layout(SMALL, 1_024));

    let working = &rig.builder.working;
    let (_manifest, chunks) = working.raw_supergraph().unwrap();
    let held = working.supergraph().unwrap();
    assert!(Arc::ptr_eq(&held.text, &chunks[0].text));
}

#[test]
fn a_supergraph_is_exposed_only_when_its_manifest_and_every_chunk_are_present() {
    let mut rig = Rig::new();
    let (text, mut edits) = large();
    let last = edits.pop().unwrap();
    rig.apply(edits);
    rig.builder.flush();
    assert_eq!(rig.snapshot().supergraph(), None);

    rig.apply(vec![last]);
    rig.builder.flush();

    assert_eq!(supergraph_text(&rig), Some(text));
}

#[test]
fn a_newer_supergraph_replaces_the_older_and_a_tombstone_removes_it() {
    let mut rig = Rig::new();
    let (_text, first) = large();
    let old_chunks = chunk_tombstones(&first);
    rig.apply(first);
    let mut second = layout(SMALL, 1_024);
    let new_chunks = chunk_tombstones(&second);
    second.extend(old_chunks);
    rig.apply(second);
    rig.builder.flush();
    assert_eq!(supergraph_text(&rig).as_deref(), Some(SMALL));
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    let mut removal = vec![(StateKey::SupergraphManifest, None)];
    removal.extend(new_chunks);
    rig.apply(removal);
    rig.builder.flush();

    assert_eq!(rig.snapshot().supergraph(), None);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn a_chunk_whose_content_does_not_match_its_address_withdraws_the_snapshot() {
    let mut rig = Rig::new();
    let (_text, edits) = large();
    let mut records = rig.write(edits);
    let chunk = records
        .iter_mut()
        .find(|record| matches!(record.key, StateKey::SupergraphChunk { .. }))
        .unwrap();
    let tampered = chunk.payload.as_deref().unwrap().replace("field", "fiald");
    chunk.payload = Some(tampered);

    let outcome = rig.offer_all(records);

    assert_eq!(
        outcome,
        ApplyOutcome::Rejected(SnapshotBuildError::InvalidRecord(
            InvalidStateRecord::ChunkDigest
        ))
    );
    assert_eq!(rig.builder.applied_version(), version(0));
}

#[test]
fn a_supergraph_that_does_not_hash_to_its_manifest_rejects_the_version() {
    let mut rig = Rig::new();
    let edits = layout_under(&hash_of("another supergraph"), SMALL, 1_024);

    let outcome = rig.apply(edits);

    assert_eq!(
        outcome,
        ApplyOutcome::Rejected(SnapshotBuildError::InvalidRecord(
            InvalidStateRecord::SupergraphDigest
        ))
    );
    assert_eq!(rig.builder.applied_version(), version(0));
    assert_eq!(
        InvalidStateRecord::SupergraphDigest.to_string(),
        "The supergraph of the policy state does not match its hash."
    );
}

#[test]
fn a_supergraph_above_the_size_limit_rejects_the_version() {
    let mut rig = Rig::new();
    let piece = "s".repeat(MAX_SUPERGRAPH_BYTES / 2 + 1);
    let supergraph = hash_of(&piece.repeat(2));
    let chunk = PolicyState::SupergraphChunk(SupergraphChunk {
        supergraph: supergraph.clone(),
        text: Arc::from(piece.as_str()),
    });
    let address = Sha256PolicyDigest.content_id(&rig.encode(&chunk));
    let (first, second) = (address.clone(), address);
    let edits = vec![
        (
            StateKey::SupergraphManifest,
            Some(PolicyState::SupergraphManifest(SupergraphManifest {
                supergraph: supergraph.clone(),
                chunks: vec![first.clone(), second],
                bindings: iam_domain::SubgraphBindings::default(),
            })),
        ),
        (
            StateKey::SupergraphChunk {
                supergraph,
                chunk: first,
            },
            Some(chunk),
        ),
    ];

    let outcome = rig.apply(edits);

    assert_eq!(
        outcome,
        ApplyOutcome::Rejected(SnapshotBuildError::InvalidRecord(
            InvalidStateRecord::SupergraphTooLarge
        ))
    );
    assert_eq!(
        InvalidStateRecord::SupergraphTooLarge.to_string(),
        "The supergraph of the policy state is larger than a supergraph may be."
    );
}

#[test]
fn a_rebuilt_snapshot_holds_the_supergraph_with_the_derived_hash_of_incremental_apply() {
    let mut incremental = Rig::new();
    let (text, edits) = large();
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

    assert_eq!(supergraph_text(&rebuilt), Some(text));
    assert_eq!(
        rebuilt.snapshot().derived_hash(),
        incremental.snapshot().derived_hash()
    );
    assert_ne!(rebuilt.snapshot().derived_hash(), PolicyDigestValue::ZERO);
    assert_eq!(audit_all(&mut rebuilt), Ok(SHARD_COUNT));
}

#[test]
fn the_derived_state_check_finds_a_supergraph_that_is_not_the_one_of_its_records() {
    let mut rig = Rig::new();
    rig.apply(layout(SMALL, 1_024));
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    rig.builder.working.supergraph = Some(PublishedSupergraph {
        hash: hash_of(SMALL),
        text: Arc::from("type Query"),
    });

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn the_derived_state_check_finds_a_supergraph_missing_from_the_snapshot() {
    let mut rig = Rig::new();
    rig.apply(layout(SMALL, 1_024));

    rig.builder.working.supergraph = None;

    assert!(audit_all(&mut rig).is_err());
}
