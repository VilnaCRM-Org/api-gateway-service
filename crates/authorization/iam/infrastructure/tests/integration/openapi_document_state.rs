//! The `OpenAPI` document a service publishes in the policy state (ADR 0033, Story 2.1): written in
//! the transaction of the activation or the retirement that changes it, and decoded into the
//! snapshot a gateway rebuilds from the state rows.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    CatalogueStatement, CatalogueStatementParts, ChangeStatement, ContentHash, DecisionEffect,
    IamUnitOfWork as _, InvalidStateRecord, LogEpoch, OpenApiSpecStatement, PermissionKeyKind,
    PolicyDigestValue, PolicyVersion, PolicyView as _, RepositoryError, Republication, ServiceName,
    SpecId, SpecStatus, SpecTransition, StateKey,
};
use iam_infrastructure::{
    ArcSwapPolicySnapshot, JsonStateRecordCodec, MatchitRouteTableCompiler, PUBLISH_INTERVAL,
    PgIamUnitOfWork, PolicySnapshotBuilder, RawEntry, Sha256PolicyDigest, SnapshotBuildError,
    SnapshotPorts,
};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use test_support::boot_clock::FakeBootClock;
use test_support::catalogue::catalogue_change;
use test_support::openapi_spec::{DOCUMENT_FIXTURE, openapi_spec, openapi_spec_change};
use test_support::seed::TestRng;

use crate::state_rows::{assert_head_matches_records, epoch_row, resync_start, with_statements};

const SERVICE: &str = "billing";
const ONE_MIB: usize = 1_048_576;

fn service() -> ServiceName {
    ServiceName::new(SERVICE).unwrap()
}

fn at(minutes: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .and_then(|start| start.checked_add(Duration::from_secs(minutes.checked_mul(60)?)))
        .unwrap()
}

fn hex_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        })
}

/// A document of the fixture's shape that is larger than `bytes` once it is stored.
fn large_document(bytes: usize) -> String {
    format!(
        r#"{{"openapi":"3.1.0","info":{{"title":"Billing","version":"2","description":"{}"}},"paths":{{}}}}"#,
        "\"quoted\" "
            .repeat(bytes.div_ceil(10))
            .replace('"', "\\\"")
    )
}

/// Stores a draft version of the billing service with `document`.
async fn draft(pool: &PgPool, rng: &mut TestRng, document: &str) -> SpecId {
    let hash = ContentHash::new(&Sha256::digest(document.as_bytes())).unwrap();
    let spec = openapi_spec(rng, &service(), SpecStatus::Draft, hash);
    let change = openapi_spec_change(
        rng,
        vec![OpenApiSpecStatement::insert(&spec, document.to_owned())],
    );
    PgIamUnitOfWork::new(pool.clone())
        .commit(change, iam_domain::WriteMode::Published)
        .await
        .unwrap();
    spec.parts().id
}

/// A statement that moves `spec_id` from `from` to `to` at minute `minute`.
fn moved(spec_id: SpecId, (from, to): (SpecStatus, SpecStatus), minute: u64) -> ChangeStatement {
    let parts = CatalogueStatementParts {
        kind: PermissionKeyKind::Rest,
        service: service(),
        transition: SpecTransition {
            spec_id,
            from,
            to,
            activated_at: Some(at(minute)),
            retired_at: (to == SpecStatus::Retired).then(|| at(minute)),
        },
        created: Vec::new(),
        reflagged: Vec::new(),
        reactivated: Vec::new(),
        deactivated: Vec::new(),
        orphaned: Vec::new(),
        renames: Vec::new(),
        at: at(minute),
    };
    ChangeStatement::ApplyCatalogue(Box::new(CatalogueStatement::new(parts).unwrap()))
}

async fn commit(pool: &PgPool, rng: &mut TestRng, statement: ChangeStatement) {
    let ChangeStatement::ApplyCatalogue(statement) = statement else {
        panic!("not a catalogue statement");
    };
    PgIamUnitOfWork::new(pool.clone())
        .commit(
            catalogue_change(rng, DecisionEffect::Affected, vec![*statement]),
            iam_domain::WriteMode::Published,
        )
        .await
        .unwrap();
}

async fn activate(pool: &PgPool, rng: &mut TestRng, spec_id: SpecId, minute: u64) {
    let statement = moved(spec_id, (SpecStatus::Draft, SpecStatus::Active), minute);
    commit(pool, rng, statement).await;
}

async fn retire(pool: &PgPool, rng: &mut TestRng, spec_id: SpecId, minute: u64) {
    let statement = moved(spec_id, (SpecStatus::Active, SpecStatus::Retired), minute);
    commit(pool, rng, statement).await;
}

/// The state rows of the version `version`: key and payload, in the order of the outbox.
async fn rows_of(pool: &PgPool, version: i64) -> Vec<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT record_key, payload FROM iam_outbox
        WHERE kind = 'state' AND policy_version = $1 ORDER BY position",
    )
    .bind(version)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn openapi_rows(rows: &[(String, Option<String>)]) -> Vec<(String, Option<String>)> {
    rows.iter()
        .filter(|(key, _payload)| key.starts_with("openapi/"))
        .cloned()
        .collect()
}

fn manifest_json(rows: &[(String, Option<String>)]) -> serde_json::Value {
    let (_key, payload) = rows
        .iter()
        .find(|(key, _payload)| key == "openapi/billing/manifest")
        .unwrap();
    serde_json::from_str(payload.as_deref().unwrap()).unwrap()
}

/// The live entries of the policy state, the last row of each key that is not a tombstone, as
/// a gateway bootstrap reads them, with the version, the log epoch and the digest of the head.
async fn live_entries(
    pool: &PgPool,
) -> (Vec<RawEntry>, PolicyVersion, LogEpoch, PolicyDigestValue) {
    let rows: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT record_key, payload, policy_version FROM iam_outbox
        WHERE kind = 'state' ORDER BY position",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut live = std::collections::BTreeMap::new();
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

fn builder() -> (PolicySnapshotBuilder, Arc<ArcSwapPolicySnapshot>) {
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
async fn an_activation_publishes_the_document_in_its_own_version_and_transaction(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let spec = draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;

    activate(&pool, &mut rng, spec, 1).await;

    let rows = rows_of(&pool, 1).await;
    let documents = openapi_rows(&rows);
    let manifest = manifest_json(&rows);
    let hash = hex_hash(DOCUMENT_FIXTURE);
    let chunk_id = manifest["chunks"][0].as_str().unwrap();
    assert_eq!(manifest["document"], hash.as_str());
    assert_eq!(manifest["chunks"].as_array().unwrap().len(), 1);
    assert_eq!(
        documents
            .iter()
            .map(|row| row.0.as_str())
            .collect::<Vec<_>>(),
        [
            "openapi/billing/manifest".to_owned(),
            format!("openapi/billing/{hash}/{chunk_id}"),
        ]
    );
    let chunk: serde_json::Value =
        serde_json::from_str(documents[1].1.as_deref().unwrap()).unwrap();
    assert_eq!(chunk["text"], DOCUMENT_FIXTURE);
    assert_eq!(rows.last().unwrap().0, "__head");
    assert_head_matches_records(&pool).await;
    let published: String = sqlx::query_scalar(
        "SELECT published_state FROM iam_openapi_published WHERE service = 'billing'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(Some(published), documents[0].1);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_document_larger_than_a_chunk_is_cut_into_chunks_of_at_most_one_mebibyte(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let document = large_document(2_098_152);
    let spec = draft(&pool, &mut rng, &document).await;

    activate(&pool, &mut rng, spec, 1).await;

    let rows = rows_of(&pool, 1).await;
    let manifest = manifest_json(&rows);
    let sizes: Vec<usize> = openapi_rows(&rows)
        .iter()
        .skip(1)
        .map(|(_key, payload)| payload.as_deref().unwrap().len())
        .collect();
    let text: String = manifest["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| {
            let row = openapi_rows(&rows)
                .into_iter()
                .find(|(key, _payload)| key.ends_with(id.as_str().unwrap()))
                .unwrap();
            let chunk: serde_json::Value = serde_json::from_str(&row.1.unwrap()).unwrap();
            chunk["text"].as_str().unwrap().to_owned()
        })
        .collect();
    assert!(sizes.len() >= 3);
    assert!(sizes.iter().all(|size| *size <= ONE_MIB), "{sizes:?}");
    assert_eq!(text, document);
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn with_two_active_versions_the_manifest_names_the_most_recently_activated(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let second_document = DOCUMENT_FIXTURE.replace(r#""version":"1""#, r#""version":"2""#);
    let first = draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;
    activate(&pool, &mut rng, first, 1).await;
    let second = draft(&pool, &mut rng, &second_document).await;

    activate(&pool, &mut rng, second, 2).await;

    let rows = rows_of(&pool, 2).await;
    let first_hash = hex_hash(DOCUMENT_FIXTURE);
    assert_eq!(
        manifest_json(&rows)["document"],
        hex_hash(&second_document).as_str()
    );
    assert!(
        openapi_rows(&rows)
            .iter()
            .any(|(key, payload)| key.contains(&first_hash) && payload.is_none()),
        "the chunk of the older document is tombstoned"
    );
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn retiring_the_only_active_version_tombstones_the_manifest_and_the_snapshot_drops_it(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    let spec = draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;
    activate(&pool, &mut rng, spec, 1).await;

    retire(&pool, &mut rng, spec, 2).await;

    let rows = openapi_rows(&rows_of(&pool, 2).await);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(_key, payload)| payload.is_none()));
    assert_eq!(rows[0].0, "openapi/billing/manifest");
    assert_head_matches_records(&pool).await;
    let published: Option<String> = sqlx::query_scalar(
        "SELECT published_state FROM iam_openapi_published WHERE service = 'billing'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(published, None);
    let (entries, version, log_epoch, digest) = live_entries(&pool).await;
    let (mut builder, cell) = builder();
    builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap();
    let snapshot = cell.current().unwrap();
    assert_eq!(snapshot.openapi_document(&service()), None);
    assert_eq!(snapshot.openapi_documents().len(), 0);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_snapshot_rebuilt_from_the_state_rows_exposes_the_document_text_and_hash(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let spec = draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;
    activate(&pool, &mut rng, spec, 1).await;
    let (entries, version, log_epoch, digest) = live_entries(&pool).await;
    let (mut builder, cell) = builder();

    builder
        .rebuild_verified(&entries, version, (log_epoch, digest))
        .unwrap();

    let snapshot = cell.current().unwrap();
    let document = snapshot.openapi_document(&service()).unwrap();
    assert_eq!(document.text, DOCUMENT_FIXTURE);
    assert_eq!(document.hash.as_str(), hex_hash(DOCUMENT_FIXTURE));
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_chunk_whose_digest_does_not_match_refuses_the_snapshot(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let spec = draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;
    activate(&pool, &mut rng, spec, 1).await;
    let (mut entries, version, log_epoch, digest) = live_entries(&pool).await;
    let chunk = entries
        .iter_mut()
        .find(|entry| matches!(entry.key, StateKey::OpenApiChunk { .. }))
        .unwrap();
    chunk.payload = chunk.payload.replace("Billing", "Invoice");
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
async fn a_resync_publishes_a_document_that_was_active_before_documents_were_published(
    pool: PgPool,
) {
    let mut rng = TestRng::from_env();
    draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;
    sqlx::query("UPDATE iam_openapi_specs SET status = 'active', activated_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    let (log_epoch, version) = epoch_row(&pool).await;
    let unit = PgIamUnitOfWork::new(pool.clone());
    let start = with_statements(&mut rng, vec![resync_start(log_epoch, version)]);
    unit.commit(start, iam_domain::WriteMode::Published)
        .await
        .unwrap();
    assert_head_matches_records(&pool).await;
    let republish =
        ChangeStatement::RepublishState(Box::new(Republication::new(Vec::new(), vec![service()])));

    unit.commit(
        with_statements(&mut rng, vec![republish]),
        iam_domain::WriteMode::Published,
    )
    .await
    .unwrap();

    let (_log_epoch, last) = epoch_row(&pool).await;
    let rows = openapi_rows(&rows_of(&pool, last).await);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|(_key, payload)| payload.is_some()));
    assert_head_matches_records(&pool).await;
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn an_unreadable_published_manifest_refuses_the_change(pool: PgPool) {
    let mut rng = TestRng::from_env();
    let spec = draft(&pool, &mut rng, DOCUMENT_FIXTURE).await;
    activate(&pool, &mut rng, spec, 1).await;

    sqlx::query("INSERT INTO iam_catalogue_published VALUES ('billing', 'not a manifest')")
        .execute(&pool)
        .await
        .unwrap();
    let catalogue = retirement(&pool, &mut rng, spec).await;
    sqlx::query("DELETE FROM iam_catalogue_published")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE iam_openapi_published SET published_state = 'not a manifest'")
        .execute(&pool)
        .await
        .unwrap();
    let document = retirement(&pool, &mut rng, spec).await;

    assert!(
        matches!(catalogue, Err(RepositoryError::Unavailable(_))),
        "{catalogue:?}"
    );
    assert!(
        matches!(document, Err(RepositoryError::Unavailable(_))),
        "{document:?}"
    );
}

/// Retires the active `spec_id` and returns how the commit went.
async fn retirement(
    pool: &PgPool,
    rng: &mut TestRng,
    spec_id: SpecId,
) -> Result<(), RepositoryError> {
    let statement = moved(spec_id, (SpecStatus::Active, SpecStatus::Retired), 2);
    let ChangeStatement::ApplyCatalogue(statement) = statement else {
        panic!("not a catalogue statement");
    };
    PgIamUnitOfWork::new(pool.clone())
        .commit(
            catalogue_change(rng, DecisionEffect::Affected, vec![*statement]),
            iam_domain::WriteMode::Published,
        )
        .await
        .map(|_committed| ())
}
