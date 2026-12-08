//! The `Role` entity of IAM's Federation v2 subgraph (FR-17): the reference resolver that the
//! federation router reaches through `_entities` with a `Role` representation.

use async_graphql::{Context, ID};
use shared_application::http::Problem;

use super::authorization::{CallerRuleCheck, GraphQlRequestId};
use super::{RoleObject, role_field};
use crate::error::IamError;

/// The coordinate whose rule the entity applies: an entity read is a `Query.role` read.
const ROLE_READ: &str = "Query.role";

/// The role of `id` for a `Role` representation, with the rule of `Query.role`; `None` when it is
/// unknown or deleted.
///
/// `_entities` is no IAM root field, so the authorization extension lets it through, and this
/// resolver enforces the row of `Query.role` itself, as the nested `Role.permissions` field does.
/// The rule is decided once per request, whatever the number of representations, so that a
/// refused caller costs one decision and one audit record; the schema caps the representations of
/// a request as well.
pub(super) async fn role_entity_field(
    ctx: &Context<'_>,
    id: &ID,
) -> Result<Option<RoleObject>, Problem> {
    let principal = super::require_caller(ctx)?;
    ctx.data_opt::<CallerRuleCheck>()
        .ok_or_else(|| Problem::from(IamError::PermissionDenied))?
        .enforce_entity_read(
            principal,
            ROLE_READ,
            ctx.data_opt::<GraphQlRequestId>()
                .map(GraphQlRequestId::as_str),
        )
        .await?;
    role_field(ctx, id).await
}

#[cfg(test)]
mod tests;
