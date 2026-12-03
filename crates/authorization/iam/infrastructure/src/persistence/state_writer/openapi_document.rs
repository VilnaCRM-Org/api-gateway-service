//! The `OpenAPI` document a service publishes in the policy state (ADR 0033): the document of its
//! most recently activated active version, as a manifest and content-addressed chunks, read with the
//! catalogue of the service in the transaction of an activation or a retirement.
//!
//! The state before a change is the one the topic holds: the document the stored published manifest
//! names, so a document that was active before the documents were published is not taken away from
//! a topic that never held it. The statements are checked at run time, so the offline query
//! metadata does not hold them.

use iam_domain::{
    ChunkId, OpenApiDocumentLayout, OpenApiDocumentSource, PolicyState, RepositoryError,
    ServiceName, StateKey, StateRecordCodec as _,
};
use sqlx::PgConnection;

use super::{CatalogueEpochs, States, unusable};
use crate::persistence::role::translate;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

/// The newest active version of a service: the most recently activated, the newest identifier
/// first among versions activated at the same instant.
const CURRENT: &str = "SELECT encode(content_hash, 'hex'), document FROM iam_openapi_specs
    WHERE service = $1 AND status = 'active'
    ORDER BY activated_at DESC NULLS LAST, id DESC
    LIMIT 1";

/// The version of a service whose content hash a published manifest names.
const BY_HASH: &str = "SELECT encode(content_hash, 'hex'), document FROM iam_openapi_specs
    WHERE service = $1 AND content_hash = decode($2, 'hex')";

/// The manifest and the chunks of the document of `service`: the one the tables hold now, or the
/// one the topic holds, as `epochs` says. A service without such a document has none.
pub(super) async fn read_document(
    connection: &mut PgConnection,
    service: &ServiceName,
    epochs: CatalogueEpochs,
) -> Result<States, RepositoryError> {
    let found = match epochs {
        CatalogueEpochs::Current => read_current(connection, service).await?,
        CatalogueEpochs::Published => read_published(connection, service).await?,
    };
    let Some((hash, text)) = found else {
        return Ok(States::new());
    };
    let document = ChunkId::new(&hash).map_err(unusable)?;
    let layout = OpenApiDocumentLayout::build(
        OpenApiDocumentSource {
            service,
            document: &document,
            text: &text,
        },
        (&JsonStateRecordCodec, &Sha256PolicyDigest),
    )
    .map_err(unusable)?;
    Ok(layout.states().iter().cloned().collect())
}

async fn read_current(
    connection: &mut PgConnection,
    service: &ServiceName,
) -> Result<Option<(String, String)>, RepositoryError> {
    sqlx::query_as::<_, (String, String)>(CURRENT)
        .bind(service.as_str())
        .fetch_optional(&mut *connection)
        .await
        .map_err(translate)
}

/// The document that the manifest the topic holds for `service` names, or `None` when the topic
/// holds no manifest for it.
async fn read_published(
    connection: &mut PgConnection,
    service: &ServiceName,
) -> Result<Option<(String, String)>, RepositoryError> {
    let published = sqlx::query_scalar::<_, String>(
        "SELECT published_state FROM iam_openapi_published WHERE service = $1",
    )
    .bind(service.as_str())
    .fetch_optional(&mut *connection)
    .await
    .map_err(translate)?;
    let key = StateKey::OpenApiManifest(service.clone());
    let state = published
        .map(|payload| {
            JsonStateRecordCodec
                .decode(&key, &payload)
                .map_err(unusable)
        })
        .transpose()?;
    let Some(PolicyState::OpenApiManifest(manifest)) = state else {
        return Ok(None);
    };
    sqlx::query_as::<_, (String, String)>(BY_HASH)
        .bind(service.as_str())
        .bind(manifest.document.as_str())
        .fetch_optional(&mut *connection)
        .await
        .map_err(translate)
}

/// Stores the manifest of `service` as published, or removes it for a tombstone.
pub(super) async fn store_published_manifest(
    connection: &mut PgConnection,
    service: &ServiceName,
    payload: Option<&str>,
) -> Result<(), RepositoryError> {
    let done = if let Some(payload) = payload {
        sqlx::query(
            "INSERT INTO iam_openapi_published (service, published_state) VALUES ($1, $2)
            ON CONFLICT (service) DO UPDATE SET published_state = EXCLUDED.published_state",
        )
        .bind(service.as_str())
        .bind(payload)
        .execute(&mut *connection)
        .await
    } else {
        sqlx::query("DELETE FROM iam_openapi_published WHERE service = $1")
            .bind(service.as_str())
            .execute(&mut *connection)
            .await
    };
    done.map(|_done| ()).map_err(translate)
}

#[cfg(test)]
mod tests;
