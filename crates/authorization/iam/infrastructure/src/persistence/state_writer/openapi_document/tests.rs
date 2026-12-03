use iam_domain::{
    OpenApiDocumentManifest, PolicyState, ServiceName, StateKey, StateRecordCodec as _,
};
use sqlx::PgPool;

use super::{read_document, store_published_manifest};
use crate::persistence::state_writer::{CatalogueEpochs, States};
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;

const SERVICE: &str = "core";

fn service() -> ServiceName {
    ServiceName::new(SERVICE).unwrap()
}

/// Stores a version of `core` with `document` and `status`, activated `minutes` after a fixed
/// instant when it is not a draft.
async fn seed(pool: &PgPool, document: &str, status: &str, minutes: i32) {
    sqlx::query(
        "INSERT INTO iam_openapi_specs (id, service, content_hash, document, status, uploaded_by,
            created_at, activated_at)
        VALUES (gen_random_uuid(), $1, sha256(convert_to($2, 'UTF8')), $2, $3, 'system:test',
            now(), CASE WHEN $3 = 'draft' THEN NULL
                ELSE TIMESTAMPTZ '2026-01-01 00:00:00+00' + make_interval(mins => $4) END)",
    )
    .bind(SERVICE)
    .bind(document)
    .bind(status)
    .bind(minutes)
    .execute(pool)
    .await
    .unwrap();
}

fn manifest_of(states: &States) -> &OpenApiDocumentManifest {
    let Some(PolicyState::OpenApiManifest(manifest)) =
        states.get(&StateKey::OpenApiManifest(service()))
    else {
        panic!("no manifest");
    };
    manifest
}

fn text_of(states: &States) -> String {
    states
        .values()
        .filter_map(|state| {
            if let PolicyState::OpenApiChunk(chunk) = state {
                Some(chunk.text.clone())
            } else {
                None
            }
        })
        .collect()
}

async fn current(pool: &PgPool) -> States {
    let mut connection = pool.acquire().await.unwrap();
    read_document(&mut connection, &service(), CatalogueEpochs::Current)
        .await
        .unwrap()
}

async fn published(pool: &PgPool) -> States {
    let mut connection = pool.acquire().await.unwrap();
    read_document(&mut connection, &service(), CatalogueEpochs::Published)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn a_service_without_an_active_version_has_no_document(pool: PgPool) {
    seed(&pool, r#"{"openapi":"3.1.0","draft":true}"#, "draft", 0).await;
    seed(&pool, r#"{"openapi":"3.1.0","retired":true}"#, "retired", 1).await;

    assert!(current(&pool).await.is_empty());
    assert!(published(&pool).await.is_empty());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_document_is_the_one_of_the_most_recently_activated_active_version(pool: PgPool) {
    let newest = r#"{"openapi":"3.1.0","newest":true}"#;
    seed(&pool, r#"{"openapi":"3.1.0","older":true}"#, "active", 1).await;
    seed(&pool, newest, "active", 5).await;
    seed(&pool, r#"{"openapi":"3.1.0","middle":true}"#, "active", 3).await;

    let states = current(&pool).await;

    let hash: String = sqlx::query_scalar("SELECT encode(sha256(convert_to($1, 'UTF8')), 'hex')")
        .bind(newest)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(manifest_of(&states).document.as_str(), hash);
    assert_eq!(manifest_of(&states).chunks.len(), 1);
    assert_eq!(text_of(&states), newest);
    assert_eq!(states.len(), 2);
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_document_before_a_change_is_the_one_the_published_manifest_names(pool: PgPool) {
    let first = r#"{"openapi":"3.1.0","first":true}"#;
    seed(&pool, first, "active", 1).await;
    let mut connection = pool.acquire().await.unwrap();
    let before = read_document(&mut connection, &service(), CatalogueEpochs::Current)
        .await
        .unwrap();
    let manifest = PolicyState::OpenApiManifest(manifest_of(&before).clone());
    let payload = JsonStateRecordCodec.encode(&manifest).unwrap();
    store_published_manifest(&mut connection, &service(), Some(&payload))
        .await
        .unwrap();
    seed(&pool, r#"{"openapi":"3.1.0","second":true}"#, "active", 2).await;

    let held = published(&pool).await;

    assert_eq!(held, before);
    assert_ne!(current(&pool).await, before);
    store_published_manifest(&mut connection, &service(), None)
        .await
        .unwrap();
    assert!(published(&pool).await.is_empty());
}
