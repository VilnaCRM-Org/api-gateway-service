//! The digest of the whole policy, recomputed from the tables for the start of a resync.
//!
//! The head digest must be the digest of the records that the topic holds. The stored digest is
//! kept incrementally, so a stored digest that drifted (a role written without publishing it before
//! its published state was kept, for one) is repaired here. The start of a resync replaces the
//! stored digest by the digest of what the topic holds: the state of every entity as the tables hold
//! it (a role as it was last published, a catalogue manifest as its service last published it), and
//! the revocation records that the topic keeps until their tombstones. The chunks of the resync then
//! move the digest by exactly what each republished record changes.

use std::collections::BTreeSet;

use iam_domain::{
    InventoryEntry, PolicyDigest as _, PolicyDigestValue, RepositoryError, StateKey,
    StateRecordCodec as _,
};
use sqlx::PgConnection;

use super::{read_before, unusable};
use crate::persistence::policy_state_inventory::{ALL, entry_of};
use crate::persistence::role::translate;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

/// The record keys of the revocation state that the tables hold.
const REVOCATIONS: &str = "
    SELECT 'revocation/session/' || session_id FROM iam_revoked_sessions
    UNION ALL
    SELECT 'revocation/user/' || user_id::text FROM iam_user_token_validity
    UNION ALL
    SELECT 'revocation/global' FROM iam_global_token_cutoff";

/// The digest of the state of every entity of the policy.
pub(super) async fn digest_of_tables(
    connection: &mut PgConnection,
) -> Result<PolicyDigestValue, RepositoryError> {
    let mut keys = BTreeSet::new();
    let mut services = BTreeSet::new();
    let rows = sqlx::query(ALL)
        .fetch_all(&mut *connection)
        .await
        .map_err(translate)?;
    for row in &rows {
        match entry_of(row)? {
            InventoryEntry::State(key) => {
                keys.insert(key);
            }
            InventoryEntry::Catalogue(service) => {
                services.insert(service);
            }
        }
    }
    let revocations = sqlx::query_scalar::<_, String>(REVOCATIONS)
        .fetch_all(&mut *connection)
        .await
        .map_err(translate)?;
    for text in &revocations {
        keys.insert(StateKey::parse(text).map_err(unusable)?);
    }
    let states = read_before(connection, &keys, &services).await?;
    states
        .iter()
        .try_fold(PolicyDigestValue::ZERO, |digest, (key, state)| {
            let payload = JsonStateRecordCodec.encode(state).map_err(unusable)?;
            Ok(digest.combined(Sha256PolicyDigest.entity_hash(key, &payload)))
        })
}
