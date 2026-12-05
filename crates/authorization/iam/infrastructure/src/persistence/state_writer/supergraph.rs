//! The active supergraph in the policy state (ADR 0034): the manifest and the content-addressed
//! chunks of the SDL of the active row of `iam_supergraphs`, read with the state of a change that
//! names the supergraph manifest.
//!
//! Every change that activates a supergraph publishes it in its own transaction, so the active row
//! before the statements of a change is the supergraph the topic holds, and the active row after
//! them is the one the change publishes. The statement is checked at run time, so the offline query
//! metadata does not hold it.

use iam_domain::{ChunkId, RepositoryError, SupergraphLayout};
use sqlx::PgConnection;

use super::{States, unusable};
use crate::persistence::role::translate;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

/// The hash and the SDL of the active supergraph.
const ACTIVE: &str = "SELECT encode(content_hash, 'hex'), sdl FROM iam_supergraphs WHERE active";

/// The manifest and the chunks of the active supergraph; none when IAM has composed none.
pub(super) async fn read_supergraph(
    connection: &mut PgConnection,
) -> Result<States, RepositoryError> {
    let active = sqlx::query_as::<_, (String, String)>(ACTIVE)
        .fetch_optional(&mut *connection)
        .await
        .map_err(translate)?;
    let Some((hash, sdl)) = active else {
        return Ok(States::new());
    };
    let supergraph = ChunkId::new(&hash).map_err(unusable)?;
    let layout = SupergraphLayout::build(
        &supergraph,
        &sdl,
        (&JsonStateRecordCodec, &Sha256PolicyDigest),
    )
    .map_err(unusable)?;
    Ok(layout.states().iter().cloned().collect())
}

#[cfg(test)]
mod tests;
