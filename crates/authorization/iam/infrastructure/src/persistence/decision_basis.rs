//! The confirmation of the basis of a guard verdict inside the transaction of its change
//! (FR-24, FR-25).
//!
//! The unit of work runs it under the lock of the policy epoch, before any write of the change:
//! every policy write commits under the same lock, so the reads here see every write committed
//! before the change and none can commit until it ends. When the locked policy version is the one
//! the verdict read, nothing changed and nothing is read; otherwise the actor's policy, the
//! catalogue epoch and the roles the verdict read are read again and compared.

use iam_domain::{
    ChangeStatement, DecisionBasis, EntityVersion, PolicyVersion, RepositoryError, RoleBasis,
};
use sqlx::PgConnection;
use sqlx::types::Uuid as SqlUuid;

use crate::persistence::policy_read::subject_policy_within;
use crate::persistence::role::translate;

/// Refuses the change with a conflict when the stored state no longer gives one of its guard
/// verdicts what it read; `locked` is the policy version the transaction locked.
///
/// # Errors
///
/// [`RepositoryError::Conflict`] when a basis is refuted, and [`RepositoryError::Unavailable`]
/// when the storage fails or a stored value is unusable.
pub(crate) async fn confirm_within(
    connection: &mut PgConnection,
    statements: &[ChangeStatement],
    locked: PolicyVersion,
) -> Result<(), RepositoryError> {
    for statement in statements {
        if let ChangeStatement::ExpectDecisionBasis(basis) = statement {
            confirm(connection, basis, locked).await?;
        }
    }
    Ok(())
}

/// Refuses the change when `basis` no longer holds at `locked`.
async fn confirm(
    connection: &mut PgConnection,
    basis: &DecisionBasis,
    locked: PolicyVersion,
) -> Result<(), RepositoryError> {
    if basis.is_current_at(locked) {
        return Ok(());
    }
    let policy = subject_policy_within(connection, basis.actor()).await?;
    let mut roles = Vec::with_capacity(basis.roles().len());
    for role in basis.roles() {
        roles.push(RoleBasis {
            role_id: role.role_id,
            version: role_version(connection, role.role_id.as_uuid().as_uuid()).await?,
        });
    }
    if basis.is_confirmed_by(&policy, &roles) {
        Ok(())
    } else {
        Err(RepositoryError::Conflict)
    }
}

/// The version of the role, none when it is unknown or deleted.
async fn role_version(
    connection: &mut PgConnection,
    id: SqlUuid,
) -> Result<Option<EntityVersion>, RepositoryError> {
    let version = sqlx::query_scalar!(
        "SELECT version FROM iam_roles WHERE id = $1 AND deleted_at IS NULL",
        id,
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(translate)?;
    version
        .map(|value| {
            EntityVersion::new(value).map_err(|error| RepositoryError::Unavailable(Box::new(error)))
        })
        .transpose()
}
