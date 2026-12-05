//! The active supergraph in the policy state (ADR 0034, Story 3.8): a `supergraph/manifest` record
//! and content-addressed `supergraph/{hash}/{chunk}` records of at most 1 MiB, written in the
//! transaction and the policy version of the activation, and decoded into the snapshot a gateway
//! rebuilds from the state rows.

use std::collections::BTreeMap;
use std::time::SystemTime;

use iam_domain::{
    ChangeStatement, ContentHasher as _, FederationStatement, IamUnitOfWork as _,
    InvalidStateRecord, MAX_CHUNK_BYTES, PolicyState, PolicyView as _, Republication, StateKey,
    StateRecordCodec as _, SupergraphActivation, WriteMode,
};
use iam_infrastructure::{
    JsonStateRecordCodec, PgIamUnitOfWork, Sha256ContentHasher, SnapshotBuildError,
};
use sqlx::PgPool;
use test_support::seed::TestRng;

use crate::state_rows::{assert_head_matches_records, epoch_row, resync_start, with_statements};
use crate::trusted_document_state::{builder, change, commit, live_entries, rows_of};

const SMALL: &str = "schema { query: Query } type Query { me: String }";

/// A supergraph of about 2.6 MiB whose encoding takes more than three chunks of 1 MiB.
fn large() -> String {
    format!(
        "type Query {{ {} }}",
        "field: String \"é\"\n".repeat(150_000)
    )
}

fn hex_hash(sdl: &str) -> String {
    Sha256ContentHasher.hash(sdl.as_bytes()).to_string()
}

async fn activate(pool: &PgPool, rng: &mut TestRng, sdl: &str) -> i64 {
    let statement = FederationStatement::ActivateSupergraph(SupergraphActivation {
        content_hash: Sha256ContentHasher.hash(sdl.as_bytes()),
        sdl: sdl.to_owned(),
        created_at: SystemTime::UNIX_EPOCH,
    });
    commit(pool, change(rng, statement)).await
}

/// The rows of `version` other than the head, as key and payload.
async fn records_of(pool: &PgPool, version: i64) -> Vec<(String, Option<String>)> {
    rows_of(pool, version)
        .await
        .into_iter()
        .filter(|(key, _payload)| key != "__head")
        .collect()
}

fn chunk_key(sdl: &str, key: &str) -> bool {
    key.starts_with(&format!("supergraph/{}/", hex_hash(sdl)))
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_activation_writes_the_manifest_and_chunks_of_at_most_1_mib_in_its_version(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let sdl = large();

    let version = activate(&pool, &mut rng, &sdl).await;

    let (_log_epoch, current) = epoch_row(&pool).await;
    assert_eq!(version, current);
    let rows = records_of(&pool, version).await;
    let (manifest_key, manifest_payload) = rows.first().unwrap();
    assert_eq!(manifest_key, "supergraph/manifest");
    let PolicyState::SupergraphManifest(manifest) = JsonStateRecordCodec
        .decode(
            &StateKey::SupergraphManifest,
            manifest_payload.as_deref().unwrap(),
        )
        .unwrap()
    else {
        panic!("a supergraph manifest");
    };
    assert_eq!(manifest.supergraph.as_str(), hex_hash(&sdl));
    assert!(manifest.chunks.len() >= 3);
    let mut texts = BTreeMap::new();
    for (key, payload) in rows.iter().skip(1) {
        let payload = payload.as_deref().unwrap();
        assert!(chunk_key(&sdl, key), "{key}");
        assert!(payload.len() <= MAX_CHUNK_BYTES);
        let key = StateKey::parse(key).unwrap();
        let PolicyState::SupergraphChunk(chunk) =
            JsonStateRecordCodec.decode(&key, payload).unwrap()
        else {
            panic!("a supergraph chunk");
        };
        texts.insert(key, chunk.text);
    }
    assert_eq!(texts.len(), manifest.chunks.len());
    let joined: String = manifest
        .chunks
        .iter()
        .map(|chunk| {
            let key = StateKey::SupergraphChunk {
                supergraph: manifest.supergraph.clone(),
                chunk: chunk.clone(),
            };
            texts[&key].to_string()
        })
        .collect();
    assert!(joined == sdl, "the chunks do not rejoin to the supergraph");
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_new_supergraph_replaces_the_manifest_and_tombstones_the_old_chunks(pool: PgPool) {
    let mut rng = TestRng::from_env();
    activate(&pool, &mut rng, SMALL).await;
    let other = "type Query { other: Int }";

    let version = activate(&pool, &mut rng, other).await;

    let rows = records_of(&pool, version).await;
    let written: Vec<(bool, bool, bool)> = rows
        .iter()
        .map(|(key, payload)| {
            (
                chunk_key(SMALL, key),
                chunk_key(other, key),
                payload.is_some(),
            )
        })
        .collect();
    assert!(written.contains(&(true, false, false)));
    assert!(written.contains(&(false, true, true)));
    assert!(
        rows.iter()
            .any(|(key, _payload)| key == "supergraph/manifest")
    );
    assert_eq!(rows.len(), 3);
    assert_head_matches_records(&pool).await;

    let again = activate(&pool, &mut rng, other).await;

    assert_eq!(records_of(&pool, again).await.len(), 0);
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_snapshot_rebuilt_from_the_state_rows_exposes_the_supergraph_text_and_hash(pool: PgPool) {
    let mut rng = TestRng::from_env();
    activate(&pool, &mut rng, SMALL).await;
    let sdl = large();
    activate(&pool, &mut rng, &sdl).await;
    let (entries, version, log_epoch, digest) = live_entries(&pool).await;
    let (mut builder, cell) = builder();

    builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap();

    let snapshot = cell.current().unwrap();
    let supergraph = snapshot.supergraph().unwrap();
    assert_eq!(&*supergraph.text, sdl);
    assert_eq!(supergraph.hash.as_str(), hex_hash(&sdl));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_chunk_that_does_not_match_its_address_withdraws_the_snapshot(pool: PgPool) {
    let mut rng = TestRng::from_env();
    activate(&pool, &mut rng, SMALL).await;
    let (mut entries, version, log_epoch, digest) = live_entries(&pool).await;
    let record = entries
        .iter_mut()
        .find(|entry| matches!(entry.key, StateKey::SupergraphChunk { .. }))
        .unwrap();
    record.payload = record.payload.replace("me: String", "me: Int");
    let (mut builder, cell) = builder();

    let error = builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap_err();

    assert_eq!(
        error,
        SnapshotBuildError::InvalidRecord(InvalidStateRecord::ChunkDigest)
    );
    assert!(cell.current().is_none());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn without_a_registered_subgraph_the_snapshot_holds_no_supergraph(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let unit = PgIamUnitOfWork::new(pool.clone());
    let (log_epoch, version) = epoch_row(&pool).await;
    unit.commit(
        with_statements(&mut rng, vec![resync_start(log_epoch, version)]),
        WriteMode::Published,
    )
    .await
    .unwrap();
    let (entries, version, log_epoch, digest) = live_entries(&pool).await;
    let (mut builder, cell) = builder();

    builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap();

    assert_eq!(cell.current().unwrap().supergraph(), None);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_resync_publishes_the_supergraph_and_keeps_the_head_digest(pool: PgPool) {
    let mut rng = TestRng::from_env();
    activate(&pool, &mut rng, SMALL).await;
    let (log_epoch, version) = epoch_row(&pool).await;
    let unit = PgIamUnitOfWork::new(pool.clone());
    let start = with_statements(&mut rng, vec![resync_start(log_epoch, version)]);
    unit.commit(start, WriteMode::Published).await.unwrap();
    assert_head_matches_records(&pool).await;
    let republish = ChangeStatement::RepublishState(Box::new(Republication::new(
        vec![StateKey::SupergraphManifest],
        Vec::new(),
    )));

    unit.commit(
        with_statements(&mut rng, vec![republish]),
        WriteMode::Published,
    )
    .await
    .unwrap();

    let (_log_epoch, last) = epoch_row(&pool).await;
    let rows = records_of(&pool, last).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "supergraph/manifest");
    assert!(chunk_key(SMALL, &rows[1].0));
    assert!(rows.iter().all(|(_key, payload)| payload.is_some()));
    assert_head_matches_records(&pool).await;
}
