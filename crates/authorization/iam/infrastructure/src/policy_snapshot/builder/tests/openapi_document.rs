//! The published `OpenAPI` documents (ADR 0033): decoded from their manifest and chunks into the
//! snapshot, refused when a chunk does not hash to its address, and covered by the derived-state
//! check.

use std::sync::Arc;

use iam_domain::{
    CHECK_GROUPS, ChunkId, DerivedStateAudit as _, InvalidStateRecord, LogEpoch, OpenApiDocument,
    OpenApiDocumentLayout, OpenApiDocumentSource, PolicyState, ServiceName, StateKey,
};

use super::support::{Edit, Rig, version};
use super::{ApplyOutcome, RawEntry, SnapshotBuildError};
use crate::policy_snapshot::fnv::SHARD_COUNT;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn hash(fill: char) -> ChunkId {
    ChunkId::new(&fill.to_string().repeat(64)).unwrap()
}

/// The manifest first and then the chunks of `text`, published by `name` under `document`, in
/// chunks of at most `max` bytes.
fn layout(name: &str, document: &ChunkId, text: &str, max: usize) -> Vec<Edit> {
    let service = service(name);
    OpenApiDocumentLayout::build_bounded(
        OpenApiDocumentSource {
            service: &service,
            document,
            text,
        },
        (&JsonStateRecordCodec, &Sha256PolicyDigest),
        max,
    )
    .unwrap()
    .states()
    .iter()
    .map(|(key, state)| (key.clone(), Some(state.clone())))
    .collect()
}

/// A document of `core` that takes several chunks of 200 bytes.
fn core_document() -> (String, Vec<Edit>) {
    let text = format!(r#"{{"openapi":"3.1.0","x":"{}"}}"#, "a".repeat(300));
    let edits = layout("core", &hash('a'), &text, 200);
    assert!(edits.len() > 3);
    (text, edits)
}

fn audit_all(rig: &mut Rig) -> Result<usize, iam_domain::DerivedMismatch> {
    (0..CHECK_GROUPS).try_fold(0_usize, |total, group| {
        rig.builder
            .audit_group(group)
            .map(|checked| total.saturating_add(checked))
    })
}

#[test]
fn a_document_is_exposed_only_when_its_manifest_and_every_chunk_are_present() {
    let mut rig = Rig::new();
    let (text, mut edits) = core_document();
    let last = edits.pop().unwrap();
    rig.apply(edits);
    rig.builder.flush();
    assert_eq!(rig.snapshot().openapi_document(&service("core")), None);
    assert_eq!(rig.snapshot().openapi_documents().len(), 0);

    rig.apply(vec![last]);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    let expected = OpenApiDocument {
        hash: hash('a'),
        text,
    };
    assert_eq!(snapshot.openapi_document(&service("core")), Some(&expected));
    assert_eq!(
        snapshot.openapi_documents(),
        vec![(&service("core"), &expected)]
    );
    assert_eq!(snapshot.openapi_document(&service("billing")), None);
}

#[test]
fn every_service_exposes_its_own_document_in_service_order() {
    let mut rig = Rig::new();
    let mut edits = layout("core", &hash('a'), r#"{"core":1}"#, 1_024);
    edits.extend(layout("billing", &hash('b'), r#"{"billing":1}"#, 1_024));
    rig.apply(edits);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    let documents: Vec<(&str, &str)> = snapshot
        .openapi_documents()
        .into_iter()
        .map(|(service, document)| (service.as_str(), document.text.as_str()))
        .collect();
    assert_eq!(
        documents,
        [("billing", r#"{"billing":1}"#), ("core", r#"{"core":1}"#)]
    );
}

#[test]
fn a_newer_document_replaces_the_older_and_a_tombstone_removes_it() {
    let mut rig = Rig::new();
    let (_text, first) = core_document();
    let old_chunks: Vec<Edit> = first
        .iter()
        .skip(1)
        .map(|(key, _state)| (key.clone(), None))
        .collect();
    rig.apply(first);
    let mut second = layout("core", &hash('b'), r#"{"openapi":"3.1.0"}"#, 1_024);
    second.extend(old_chunks);
    rig.apply(second);
    rig.builder.flush();
    assert_eq!(
        rig.snapshot()
            .openapi_document(&service("core"))
            .map(|document| document.hash.clone()),
        Some(hash('b'))
    );

    rig.apply(vec![(StateKey::OpenApiManifest(service("core")), None)]);
    rig.builder.flush();

    assert_eq!(rig.snapshot().openapi_document(&service("core")), None);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn a_chunk_whose_content_does_not_match_its_address_rejects_the_version() {
    let mut rig = Rig::new();
    let (_text, edits) = core_document();
    let mut records = rig.write(edits);
    let chunk = records
        .iter_mut()
        .find(|record| matches!(record.key, StateKey::OpenApiChunk { .. }))
        .unwrap();
    let tampered = chunk.payload.as_deref().unwrap().replace("aaaa", "bbbb");
    chunk.payload = Some(tampered);

    let outcome = rig.offer_all(records);

    assert_eq!(
        outcome,
        ApplyOutcome::Rejected(SnapshotBuildError::InvalidRecord(
            InvalidStateRecord::ChunkDigest
        ))
    );
    assert_eq!(rig.builder.applied_version(), version(0));
    assert_eq!(
        InvalidStateRecord::ChunkDigest.to_string(),
        "The content of a chunk does not match its address."
    );
}

#[test]
fn a_rebuilt_snapshot_holds_the_documents_with_the_derived_hash_of_incremental_apply() {
    let mut incremental = Rig::new();
    let (text, edits) = core_document();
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
    assert_eq!(
        snapshot
            .openapi_document(&service("core"))
            .map(|document| document.text.clone()),
        Some(text)
    );
    assert_eq!(
        snapshot.derived_hash(),
        incremental.snapshot().derived_hash()
    );
    assert_ne!(snapshot.derived_hash(), iam_domain::PolicyDigestValue::ZERO);
    assert_eq!(audit_all(&mut rebuilt), Ok(SHARD_COUNT));
}

#[test]
fn a_rebuild_with_a_tampered_chunk_is_refused() {
    let mut rig = Rig::new();
    let (_text, edits) = core_document();
    let entries: Vec<RawEntry> = edits
        .iter()
        .map(|(key, state)| {
            let payload = rig.encode(state.as_ref().unwrap());
            RawEntry {
                key: key.clone(),
                version: version(1),
                payload: if matches!(key, StateKey::OpenApiChunk { .. }) {
                    payload.replace("aaaa", "bbbb")
                } else {
                    payload
                },
            }
        })
        .collect();

    let error = rig
        .builder
        .rebuild(&entries, version(1), LogEpoch::new(1).unwrap())
        .unwrap_err();

    assert_eq!(
        error,
        SnapshotBuildError::InvalidRecord(InvalidStateRecord::ChunkDigest)
    );
}

#[test]
fn the_derived_state_check_finds_a_document_that_differs_from_its_records() {
    let mut rig = Rig::new();
    let (_text, edits) = core_document();
    rig.apply(edits);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    Arc::make_mut(&mut rig.builder.working.openapi_documents).insert(
        service("core"),
        Arc::new(OpenApiDocument {
            hash: hash('a'),
            text: "{}".to_owned(),
        }),
    );

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn the_derived_state_check_finds_a_document_whose_records_are_gone() {
    let mut rig = Rig::new();
    let (_text, edits) = core_document();
    rig.apply(edits);
    let documents = Arc::clone(&rig.builder.working.openapi_documents);
    rig.apply(vec![(StateKey::OpenApiManifest(service("core")), None)]);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    rig.builder.working.openapi_documents = documents;

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn a_manifest_or_a_chunk_key_that_holds_another_state_gives_no_document() {
    let mut rig = Rig::new();
    let (_text, edits) = core_document();
    rig.apply(edits.clone());
    let manifest_key = StateKey::OpenApiManifest(service("core"));
    let chunk_key = edits[1].0.clone();
    let foreign = |key: &StateKey| {
        let mut entry = rig.builder.working.shards.get(key).unwrap().clone();
        entry.state = PolicyState::Head(iam_domain::PolicyHead {
            version: version(1),
            digest: iam_domain::PolicyDigestValue::ZERO,
        });
        entry
    };
    let (wrong_manifest, wrong_chunk) = (foreign(&manifest_key), foreign(&chunk_key));
    assert!(
        rig.builder
            .working
            .assembled_openapi_document(&service("core"))
            .is_some()
    );

    rig.builder.working.shards.insert(chunk_key, wrong_chunk);
    assert!(
        rig.builder
            .working
            .assembled_openapi_document(&service("core"))
            .is_none()
    );
    rig.builder
        .working
        .shards
        .insert(manifest_key, wrong_manifest);
    assert!(
        rig.builder
            .working
            .assembled_openapi_document(&service("core"))
            .is_none()
    );
}
