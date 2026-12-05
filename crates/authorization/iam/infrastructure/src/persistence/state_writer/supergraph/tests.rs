use iam_domain::{ContentHasher as _, PolicyState, StateKey};
use sqlx::PgPool;

use super::read_supergraph;
use crate::content_hasher::Sha256ContentHasher;

/// Stores `sdl` as a supergraph, active or not.
async fn seed(pool: &PgPool, sdl: &str, active: bool) {
    sqlx::query(
        "INSERT INTO iam_supergraphs (content_hash, sdl, policy_version, created_at, active)
        VALUES (sha256(convert_to($1, 'UTF8')), $1, 1, now(), $2)",
    )
    .bind(sdl)
    .bind(active)
    .execute(pool)
    .await
    .unwrap();
}

/// The sha256 of `text` in lower-case hexadecimal.
fn hex_sha256(text: &str) -> String {
    Sha256ContentHasher.hash(text.as_bytes()).to_string()
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn without_an_active_supergraph_nothing_is_read(pool: PgPool) {
    seed(&pool, "schema { query: Query }", false).await;
    let mut connection = pool.acquire().await.unwrap();

    let states = read_supergraph(&mut connection).await.unwrap();

    assert!(states.is_empty());
}

#[sqlx::test(migrator = "shared_infrastructure::persistence::MIGRATOR")]
async fn the_active_supergraph_is_its_manifest_and_its_chunks(pool: PgPool) {
    seed(&pool, "schema { query: Query }", false).await;
    seed(&pool, "type Query { a: Int }", true).await;
    let mut connection = pool.acquire().await.unwrap();

    let states = read_supergraph(&mut connection).await.unwrap();

    let Some(PolicyState::SupergraphManifest(manifest)) = states.get(&StateKey::SupergraphManifest)
    else {
        panic!("no manifest");
    };
    assert_eq!(
        manifest.supergraph.as_str(),
        hex_sha256("type Query { a: Int }")
    );
    assert_eq!(manifest.chunks.len(), 1);
    let texts: Vec<String> = states
        .values()
        .filter_map(|state| {
            if let PolicyState::SupergraphChunk(chunk) = state {
                Some(chunk.text.to_string())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(texts, ["type Query { a: Int }"]);
}
