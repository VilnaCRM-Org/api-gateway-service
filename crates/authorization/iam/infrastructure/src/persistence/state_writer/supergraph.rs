//! The active supergraph in the policy state (ADR 0034): the manifest and the content-addressed
//! chunks of the SDL of the active row of `iam_supergraphs`, read with the state of a change that
//! names the supergraph manifest.
//!
//! The manifest carries the binding of every registration of `iam_subgraphs` that is bound to a
//! gateway upstream and whose graph the supergraph lists (Story 8.4); a change of a binding names
//! the manifest, so the bindings are published in the policy version of that change.
//!
//! Every change that activates a supergraph publishes it in its own transaction, so the active row
//! before the statements of a change is the supergraph the topic holds, and the active row after
//! them is the one the change publishes. The statement is checked at run time, so the offline query
//! metadata does not hold it.

use iam_domain::{
    ChunkId, RepositoryError, ServiceName, SubgraphBinding, SubgraphBindings, SubgraphName,
    SubgraphPath, SupergraphLayout, UpstreamId,
};
use sqlx::PgConnection;

use super::{States, unusable};
use crate::persistence::role::translate;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

/// The hash and the SDL of the active supergraph.
const ACTIVE: &str = "SELECT encode(content_hash, 'hex'), sdl FROM iam_supergraphs WHERE active";

/// The service, the upstream and the path of every registration bound to an upstream.
const BOUND: &str = "SELECT service, upstream_id::text, path FROM iam_subgraphs
    WHERE upstream_id IS NOT NULL AND path IS NOT NULL ORDER BY service";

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
    let bindings = SubgraphBindings::of(&sdl, read_bound(connection).await?);
    let layout = SupergraphLayout::build(
        &supergraph,
        &sdl,
        (&JsonStateRecordCodec, &Sha256PolicyDigest),
    )
    .map_err(unusable)?
    .with_bindings(bindings);
    Ok(layout.states().iter().cloned().collect())
}

/// The subgraph and the binding of every registration bound to an upstream, in service order.
async fn read_bound(
    connection: &mut PgConnection,
) -> Result<Vec<(SubgraphName, SubgraphBinding)>, RepositoryError> {
    let rows = sqlx::query_as::<_, (String, String, String)>(BOUND)
        .fetch_all(&mut *connection)
        .await
        .map_err(translate)?;
    rows.iter()
        .map(|(service, upstream, path)| bound(service, upstream, path))
        .collect()
}

/// The subgraph of `service` and its binding to `upstream` at `path`.
fn bound(
    service: &str,
    upstream: &str,
    path: &str,
) -> Result<(SubgraphName, SubgraphBinding), RepositoryError> {
    let binding = SubgraphBinding {
        upstream_id: UpstreamId::parse(upstream).map_err(unusable)?,
        path: SubgraphPath::new(path).map_err(unusable)?,
    };
    let service = ServiceName::new(service).map_err(unusable)?;
    Ok((SubgraphName::new(service), binding))
}

#[cfg(test)]
mod tests;
