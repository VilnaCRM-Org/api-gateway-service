//! The trusted documents in the policy state (ADR 0034, Story 7.3): one `trusted-document/{hash}`
//! record per document, written in the transaction and the policy version of the registration or
//! the removal, and decoded into the snapshot a gateway rebuilds from the state rows.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    ActorRef, ChangeStatement, ContentHasher as _, DecisionEffect, DocumentHash,
    FederationStatement, IamChange, IamUnitOfWork as _, InvalidStateRecord, LogEpoch,
    PolicyDigest as _, PolicyDigestValue, PolicyState, PolicyVersion, PolicyView as _,
    Republication, ServiceName, StateKey, StateRecordCodec as _, TrustedDocument,
    TrustedDocumentDraft, TrustedDocumentState, WriteMode,
};
use iam_infrastructure::{
    ArcSwapPolicySnapshot, JsonStateRecordCodec, MatchitRouteTableCompiler, PUBLISH_INTERVAL,
    PgIamUnitOfWork, PolicySnapshotBuilder, RawEntry, Sha256ContentHasher, Sha256PolicyDigest,
    SnapshotBuildError, SnapshotPorts,
};
use sqlx::PgPool;
use test_support::boot_clock::FakeBootClock;
use test_support::seed::TestRng;
use test_support::unit_of_work::{iam_change, rebuilt};

use crate::state_rows::{assert_head_matches_records, epoch_row, resync_start, with_statements};

const ME: &str = "query Me { me { id } }";
const ROLES: &str = "query Roles { roles { name } }";

/// The bootstrap budget of a gateway pod: `policy_bootstrap_seconds` warns above 30 seconds
/// (`docs/operations.md`, "Gateway pod bootstrap").
const BOOTSTRAP_BUDGET: Duration = Duration::from_secs(30);

/// The most trusted documents and the largest document (ADR 0034).
const DOCUMENTS: usize = 10_000;
const DOCUMENT_BYTES: usize = 65_536;

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap()
}

fn hash_of(document: &str) -> DocumentHash {
    DocumentHash::from(Sha256ContentHasher.hash(document.as_bytes()))
}

fn key_of(document: &str) -> String {
    format!("trusted-document/{}", hash_of(document))
}

fn registered(document: &str) -> TrustedDocument {
    TrustedDocument::register(
        TrustedDocumentDraft {
            hash: hash_of(document).as_str(),
            client_name: "web-app",
            document: document.to_owned(),
        },
        ActorRef::Service(ServiceName::new("admin-console").unwrap()),
        at(1_700_000_000),
        &Sha256ContentHasher,
    )
    .unwrap()
}

pub(crate) fn change(rng: &mut TestRng, statement: FederationStatement) -> IamChange {
    rebuilt(&iam_change(rng, DecisionEffect::Affected, 1), |parts| {
        parts.statements = vec![ChangeStatement::SaveFederation(Box::new(statement))];
    })
}

pub(crate) async fn commit(pool: &PgPool, change: IamChange) -> i64 {
    let receipt = PgIamUnitOfWork::new(pool.clone())
        .commit(change, WriteMode::Published)
        .await
        .unwrap();
    receipt.policy_version().unwrap().value()
}

async fn register(pool: &PgPool, rng: &mut TestRng, document: &str) -> i64 {
    let statement = FederationStatement::SaveTrustedDocument(registered(document));
    commit(pool, change(rng, statement)).await
}

async fn remove(pool: &PgPool, rng: &mut TestRng, document: &str) -> i64 {
    let statement = FederationStatement::RemoveTrustedDocument(hash_of(document));
    commit(pool, change(rng, statement)).await
}

/// The state rows of the version `version`: key and payload, in the order of the outbox.
pub(crate) async fn rows_of(pool: &PgPool, version: i64) -> Vec<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT record_key, payload FROM iam_outbox
        WHERE kind = 'state' AND policy_version = $1 ORDER BY position",
    )
    .bind(version)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The live entries of the policy state, the last row of each key that is not a tombstone, as a
/// gateway bootstrap reads them, with the version, the log epoch and the digest of the head.
pub(crate) async fn live_entries(
    pool: &PgPool,
) -> (Vec<RawEntry>, PolicyVersion, LogEpoch, PolicyDigestValue) {
    let rows: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT record_key, payload, policy_version FROM iam_outbox
        WHERE kind = 'state' ORDER BY position",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut live = BTreeMap::new();
    for (key, payload, version) in rows {
        if key != "__head" {
            live.insert(key, (payload, version));
        }
    }
    let entries = live
        .into_iter()
        .filter_map(|(key, (payload, version))| {
            Some(RawEntry {
                key: StateKey::parse(&key).unwrap(),
                version: PolicyVersion::new(version).unwrap(),
                payload: payload?,
            })
        })
        .collect();
    let (log_epoch, version) = epoch_row(pool).await;
    let digest: Vec<u8> = sqlx::query_scalar("SELECT digest FROM iam_policy_epoch WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap();
    (
        entries,
        PolicyVersion::new(version).unwrap(),
        LogEpoch::new(log_epoch).unwrap(),
        PolicyDigestValue::new(&digest).unwrap(),
    )
}

pub(crate) fn builder() -> (PolicySnapshotBuilder, Arc<ArcSwapPolicySnapshot>) {
    let cell = Arc::new(ArcSwapPolicySnapshot::new());
    let builder = PolicySnapshotBuilder::new(
        SnapshotPorts {
            codec: Arc::new(JsonStateRecordCodec),
            digest: Arc::new(Sha256PolicyDigest),
            compiler: Arc::new(MatchitRouteTableCompiler),
            boot_clock: Arc::new(FakeBootClock::new()),
        },
        Arc::clone(&cell),
        PUBLISH_INTERVAL,
    );
    (builder, cell)
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_registration_writes_the_record_in_its_own_version_and_a_removal_tombstones_it(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();

    let registered_in = register(&pool, &mut rng, ME).await;

    let (_log_epoch, current) = epoch_row(&pool).await;
    assert_eq!(registered_in, current);
    let rows = rows_of(&pool, registered_in).await;
    let keys: Vec<&str> = rows.iter().map(|(key, _payload)| key.as_str()).collect();
    assert_eq!(keys, [key_of(ME).as_str(), "__head"]);
    let key = StateKey::parse(&key_of(ME)).unwrap();
    let state = JsonStateRecordCodec
        .decode(&key, rows[0].1.as_deref().unwrap())
        .unwrap();
    let PolicyState::TrustedDocument(TrustedDocumentState {
        client_name,
        document,
        ..
    }) = state
    else {
        panic!("a trusted document: {state:?}");
    };
    assert_eq!((client_name.as_str(), &*document), ("web-app", ME));
    assert_head_matches_records(&pool).await;

    let removed_in = remove(&pool, &mut rng, ME).await;

    assert_eq!(removed_in, registered_in.checked_add(1).unwrap());
    assert_eq!(
        rows_of(&pool, removed_in).await[0],
        (key_of(ME), None::<String>)
    );
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_snapshot_rebuilt_from_the_state_rows_resolves_each_hash_to_its_document(pool: PgPool) {
    let mut rng = TestRng::from_env();
    register(&pool, &mut rng, ME).await;
    register(&pool, &mut rng, ROLES).await;
    register(&pool, &mut rng, "query Gone { me { id } }").await;
    remove(&pool, &mut rng, "query Gone { me { id } }").await;
    let (entries, version, log_epoch, digest) = live_entries(&pool).await;
    let (mut builder, cell) = builder();

    builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap();

    let snapshot = cell.current().unwrap();
    assert_eq!(snapshot.trusted_document(&hash_of(ME)), Some(ME));
    assert_eq!(snapshot.trusted_document(&hash_of(ROLES)), Some(ROLES));
    assert_eq!(
        snapshot.trusted_document(&hash_of("query Gone { me { id } }")),
        None
    );
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_record_whose_document_does_not_hash_to_its_key_withdraws_the_snapshot(pool: PgPool) {
    let mut rng = TestRng::from_env();
    register(&pool, &mut rng, ME).await;
    let (mut entries, version, log_epoch, digest) = live_entries(&pool).await;
    let record = entries
        .iter_mut()
        .find(|entry| matches!(entry.key, StateKey::TrustedDocument(_)))
        .unwrap();
    record.payload = record.payload.replace("Me {", "You {");
    let (mut builder, cell) = builder();

    let error = builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap_err();

    assert_eq!(
        error,
        SnapshotBuildError::InvalidRecord(InvalidStateRecord::TrustedDocumentDigest)
    );
    assert!(cell.current().is_none());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_resync_publishes_every_trusted_document_and_keeps_the_head_digest(pool: PgPool) {
    let mut rng = TestRng::from_env();
    register(&pool, &mut rng, ME).await;
    register(&pool, &mut rng, ROLES).await;
    let (log_epoch, version) = epoch_row(&pool).await;
    let unit = PgIamUnitOfWork::new(pool.clone());
    let start = with_statements(&mut rng, vec![resync_start(log_epoch, version)]);
    unit.commit(start, WriteMode::Published).await.unwrap();
    assert_head_matches_records(&pool).await;
    let keys = [ME, ROLES]
        .map(|document| StateKey::TrustedDocument(hash_of(document)))
        .to_vec();
    let republish = ChangeStatement::RepublishState(Box::new(Republication::new(keys, Vec::new())));

    unit.commit(
        with_statements(&mut rng, vec![republish]),
        WriteMode::Published,
    )
    .await
    .unwrap();

    let (_log_epoch, last) = epoch_row(&pool).await;
    let rows = rows_of(&pool, last).await;
    let published: Vec<&str> = rows
        .iter()
        .filter(|(_key, payload)| payload.is_some())
        .map(|(key, _payload)| key.as_str())
        .filter(|key| key.starts_with("trusted-document/"))
        .collect();
    let mut expected = [key_of(ME), key_of(ROLES)];
    expected.sort();
    assert_eq!(published, expected);
    assert_head_matches_records(&pool).await;
}

/// The record of the trusted document number `number`: a document of exactly
/// [`DOCUMENT_BYTES`] bytes. The canonical payload is written directly (the document needs no
/// escape), so building the 10,000 records does not dominate the test.
fn large_entry(number: usize) -> RawEntry {
    let head = format!("query Q{number} {{ me {{ id }} }} #");
    let document = format!(
        "{head}{}",
        "a".repeat(DOCUMENT_BYTES.checked_sub(head.len()).unwrap())
    );
    let hash = hash_of(&document);
    RawEntry {
        payload: format!(
            r#"{{"clientName":"web-app","document":"{document}","hash":"{hash}","schemaVersion":1}}"#
        ),
        key: StateKey::TrustedDocument(hash),
        version: PolicyVersion::new(1).unwrap(),
    }
}

#[test]
fn a_large_record_is_the_canonical_payload_of_its_state() {
    let entry = large_entry(7);

    let state = JsonStateRecordCodec
        .decode(&entry.key, &entry.payload)
        .unwrap();

    assert_eq!(JsonStateRecordCodec.encode(&state).unwrap(), entry.payload);
}

#[test]
fn ten_thousand_documents_of_64_kib_are_rebuilt_within_the_bootstrap_budget() {
    let entries: Vec<RawEntry> = (0..DOCUMENTS).map(large_entry).collect();
    let digest = entries
        .iter()
        .fold(PolicyDigestValue::ZERO, |digest, entry| {
            digest.combined(Sha256PolicyDigest.entity_hash(&entry.key, &entry.payload))
        });
    let (mut builder, cell) = builder();

    let started = tokio::time::Instant::now();
    builder
        .rebuild_verified(
            &entries,
            PolicyVersion::new(1).unwrap(),
            (LogEpoch::new(1).unwrap(), digest),
        )
        .unwrap();
    let elapsed = started.elapsed();

    eprintln!(
        "rebuild of {DOCUMENTS} trusted documents of {DOCUMENT_BYTES} bytes: {elapsed:?} against \
         the bootstrap budget of {BOOTSTRAP_BUDGET:?}"
    );
    let snapshot = cell.current().unwrap();
    for entry in &entries {
        let StateKey::TrustedDocument(hash) = &entry.key else {
            panic!("a trusted-document key");
        };
        let document = snapshot.trusted_document(hash).unwrap();
        assert_eq!(document.len(), DOCUMENT_BYTES);
    }
    assert!(
        elapsed < BOOTSTRAP_BUDGET,
        "the rebuild took {elapsed:?}, above the bootstrap budget of {BOOTSTRAP_BUDGET:?}"
    );
}
