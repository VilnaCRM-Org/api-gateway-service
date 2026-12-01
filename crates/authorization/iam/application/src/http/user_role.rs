//! REST handlers of the IAM role assignments, and the use-case calls that the GraphQL resolvers
//! share.
//!
//! A handler takes the IAM state and the problem-aware extractors only (`ApiPath`,
//! `ValidatedQuery`, `ValidatedJson`, the IAM extractors `CallerPrincipal` and
//! `IdempotencyKeyHeader`, `PreferWaitHeader`); the test of the `handler` module checks every handler against that
//! rule.

pub mod dto;

use axum::Json;
use axum::extract::State;
use axum::http::header::ETAG;
use axum::http::{HeaderName, StatusCode};
use iam_domain::{
    ActorRef, ChangeId, ChangeReceipt, IdempotencyKey, IdempotencyRequest, UserRoleId,
};
use shared_application::http::{ApiPath, Problem, ValidatedJson, ValidatedQuery, Violation};
use shared_domain::Uuid;

use super::IamState;
use super::extract::{
    CallerPrincipal, IdempotencyKeyHeader, PreferWaitHeader, VersionedWriteHeaders,
};
use super::response::{WriteHeaders, change_headers, created_headers, etag, write_status};
use crate::command::assign_user_role::AssignUserRoleCommand;
use crate::command::revoke_user_role::RevokeUserRoleCommand;
use crate::command::update_user_role::UpdateUserRoleCommand;
use crate::error::IamError;
use crate::principal::Principal;
use crate::query::get_change_receipt::GetChangeReceiptQuery;
use crate::query::get_idempotent_replay::GetIdempotentReplayQuery;
use crate::query::get_user_role::{GetUserRoleQuery, UserRoleView};
use crate::query::list_user_roles::UserRolePage;
use dto::{
    AssignUserRoleRequest, ListUserRolesParams, UpdateUserRoleRequest, UserRolePageResponse,
    UserRoleResponse, revoke_canonical_form,
};

/// The path of the assignment collection, under which a created assignment has its `Location`.
const USER_ROLES_PATH: &str = "/api/user-roles";

/// The assignment id of a path or an argument.
///
/// # Errors
///
/// [`IamError::Invalid`] with a violation of `id` when the text is not a UUID.
pub(crate) fn parse_user_role_id(text: &str) -> Result<UserRoleId, IamError> {
    UserRoleId::parse(text).map_err(|_error| {
        IamError::Invalid(vec![Violation {
            property_path: "id".to_owned(),
            message: "This value is not a valid UUID.".to_owned(),
            code: "uuid".to_owned(),
        }])
    })
}

/// Assigns a role as `caller`, or replays the assignment that `key` already committed; REST and
/// GraphQL share it.
///
/// The assignment and the receipt of the change are read back, because a command returns no data.
///
/// # Errors
///
/// The problem of a refused request: 422 for invalid values, an unknown role, a past expiry or a
/// key reused for another request, 409 for a duplicate assignment, 500 for a storage failure.
pub(crate) async fn assign_user_role(
    state: &IamState,
    caller: &Principal,
    key: Option<IdempotencyKey>,
    request: AssignUserRoleRequest,
) -> Result<(UserRoleView, ChangeReceipt), Problem> {
    let parsed = request.parse()?;
    let actor = caller.actor();
    let idempotency = key.map(|key| IdempotencyRequest {
        key,
        request_digest: state.request_digester.digest(&request.canonical_form()),
    });
    if let Some(replayed) = find_replay(state, &actor, idempotency.as_ref()).await? {
        return read_assigned(state, replayed).await;
    }
    let change_id = ChangeId::from_uuid(state.uuid_generator.generate());
    let user_role_id = UserRoleId::from_uuid(state.uuid_generator.generate());
    let command = AssignUserRoleCommand {
        change_id,
        user_role_id,
        actor,
        subject: parsed.subject,
        role_id: parsed.role_id,
        scope: parsed.scope,
        expires_at: parsed.expires_at,
        idempotency,
    };
    state.command_bus.dispatch(command).await?;
    let receipt = state
        .query_bus
        .ask(GetChangeReceiptQuery { change_id })
        .await?;
    read_assigned(state, receipt).await
}

/// The receipt of the change that the key already committed for the same request, if any.
pub(super) async fn find_replay(
    state: &IamState,
    actor: &ActorRef,
    idempotency: Option<&IdempotencyRequest>,
) -> Result<Option<ChangeReceipt>, Problem> {
    let Some(request) = idempotency else {
        return Ok(None);
    };
    let query = GetIdempotentReplayQuery {
        actor: actor.clone(),
        request: request.clone(),
    };
    Ok(state.query_bus.ask(query).await?)
}

/// The assignment that the receipt of an assignment names.
async fn read_assigned(
    state: &IamState,
    receipt: ChangeReceipt,
) -> Result<(UserRoleView, ChangeReceipt), Problem> {
    let id = UserRoleId::parse(receipt.target().target_id()).map_err(IamError::from)?;
    let user_role = find_user_role(state, id).await?.ok_or(IamError::NotFound)?;
    Ok((user_role, receipt))
}

/// Changes the expiry of the assignment `id` as `caller` when it still holds the version
/// `expected`, or replays the update that `key` already committed; REST and GraphQL share it.
///
/// The receipt of the change and the assignment are read back, because a command returns no data.
///
/// # Errors
///
/// The problem of a refused request: 404 for an unknown or revoked assignment, 409 for a concurrent
/// change, 412 for a stale version, 422 for an expiry that is invalid or not in the future or a
/// key reused for another request, 500 for a storage failure.
pub(crate) async fn update_user_role(
    state: &IamState,
    caller: &Principal,
    id: UserRoleId,
    headers: VersionedWriteHeaders,
    request: UpdateUserRoleRequest,
) -> Result<(UserRoleView, ChangeReceipt), Problem> {
    let VersionedWriteHeaders { expected, key } = headers;
    let expires_at = request.parse()?;
    let actor = caller.actor();
    let idempotency = key.map(|key| IdempotencyRequest {
        key,
        request_digest: state
            .request_digester
            .digest(&request.canonical_form(id, expected)),
    });
    let receipt = if let Some(replayed) = find_replay(state, &actor, idempotency.as_ref()).await? {
        replayed
    } else {
        let change_id = ChangeId::from_uuid(state.uuid_generator.generate());
        let command = UpdateUserRoleCommand {
            change_id,
            user_role_id: id,
            actor,
            expected,
            expires_at,
            idempotency,
        };
        state.command_bus.dispatch(command).await?;
        state
            .query_bus
            .ask(GetChangeReceiptQuery { change_id })
            .await?
    };
    let user_role = find_user_role(state, id).await?.ok_or(IamError::NotFound)?;
    Ok((user_role, receipt))
}

/// Revokes the assignment `id` as `caller` when it still holds the version `expected`, or replays
/// the revocation that `key` already committed; REST and GraphQL share it.
///
/// It returns the receipt of the change, because a command returns no data and a revoked
/// assignment can no longer be read.
///
/// # Errors
///
/// The problem of a refused request: 404 for an unknown or already revoked assignment, 409 for a
/// concurrent change, 412 for a stale version, 422 for a key reused for another request, 500 for a
/// storage failure.
pub(crate) async fn revoke_user_role(
    state: &IamState,
    caller: &Principal,
    id: UserRoleId,
    headers: VersionedWriteHeaders,
) -> Result<ChangeReceipt, Problem> {
    let VersionedWriteHeaders { expected, key } = headers;
    let actor = caller.actor();
    let idempotency = key.map(|key| IdempotencyRequest {
        key,
        request_digest: state
            .request_digester
            .digest(&revoke_canonical_form(id, expected)),
    });
    if let Some(replayed) = find_replay(state, &actor, idempotency.as_ref()).await? {
        return Ok(replayed);
    }
    let change_id = ChangeId::from_uuid(state.uuid_generator.generate());
    let command = RevokeUserRoleCommand {
        change_id,
        user_role_id: id,
        actor,
        expected,
        idempotency,
    };
    state.command_bus.dispatch(command).await?;
    Ok(state
        .query_bus
        .ask(GetChangeReceiptQuery { change_id })
        .await?)
}

/// The assignment with the identifier and its role name, none when it is unknown or revoked.
///
/// # Errors
///
/// The 500 problem of a storage failure.
pub(crate) async fn find_user_role(
    state: &IamState,
    id: UserRoleId,
) -> Result<Option<UserRoleView>, Problem> {
    Ok(state.query_bus.ask(GetUserRoleQuery { id }).await?)
}

/// One page of assignments for validated parameters.
///
/// # Errors
///
/// The 422 problem of an invalid cursor, kind or identifier, the 500 problem of a storage failure.
pub(crate) async fn list_user_roles(
    state: &IamState,
    params: ListUserRolesParams,
) -> Result<UserRolePage, Problem> {
    Ok(state.query_bus.ask(params.into_query()?).await?)
}

/// Assigns a role.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 409 for a duplicate assignment, 422 for invalid
/// values, an unknown role, a past expiry or a reused idempotency key, 500 when the storage fails.
#[utoipa::path(
    post,
    path = "/user-roles",
    operation_id = "api_user_roles_post",
    tag = "iam",
    summary = "Assigns a role to a subject.",
    description = "Assigns an existing role to a user or a service principal at global or project scope, takes the next policy version and records `iam.user_role.assigned`, and `iam.privileged_role.assigned` as well when the role grants a wildcard or a reserved `iam:` key. The triple of subject, role and scope is unique among assignments that are not revoked. A repeated `Idempotency-Key` with the same body within 24 hours returns the original result.",
    security(("bearerAuth" = [])),
    params(("Idempotency-Key" = Option<String>, Header, description = "Makes the assignment safe to repeat for 24 hours; 1 to 255 visible ASCII characters."),
        ("Prefer" = Option<String>, Header, description = "What the write waits for: `wait=published` (the default) returns once Kafka acknowledged the policy version, `wait=propagated` also waits until every gateway pod enforces it or the Sync-Fence bound passes.")),
    request_body(content = AssignUserRoleRequest, content_type = "application/json"),
    responses(
        (
            status = 201,
            description = "The role was assigned.",
            body = UserRoleResponse,
            headers(
                ("location" = String, description = "Path of the created assignment."),
                ("etag" = String, description = "The version of the assignment in double quotes."),
                ("iam-policy-version" = String, description = "The policy version that the change produced."),
                ("iam-policy-offset" = String, description = "The offset at which Kafka stored the `__head` record of the policy version; present when the change affected decisions and was acknowledged."),
                ("iam-propagation" = String, description = "`complete` or `bounded`; present when the write waited for Sync-Fence (`Prefer: wait=propagated`), `complete` when every gateway pod enforces the change and `bounded` when the bound passed with a pod that did not answer."),
                ("iam-propagation-pods-acknowledged" = String, description = "The number of gateway pods that acknowledged; present with `iam-propagation`."),
                ("iam-propagation-pods-timed-out" = String, description = "The number of gateway pods that did not answer in time; present with `iam-propagation`.")
            )
        ),
        (
            status = 202,
            description = "The change is committed and its policy version was not acknowledged by Kafka within `PUBLISH_WAIT_TIMEOUT`; it may not be in force on the gateway yet.",
            body = UserRoleResponse,
            headers(
                ("location" = String, description = "Path of the created assignment."),
                ("etag" = String, description = "The version of the assignment in double quotes."),
                ("iam-policy-version" = String, description = "The policy version that the change produced."),
                ("iam-propagation-status" = String, description = "`committed_pending_propagation`.")
            )
        ),
        (status = 400, description = "Invalid input.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 409, description = "The role is already assigned to the subject at this scope.", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "Request body too large.", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed: an invalid value, an unknown role (`roleId`), an expiry in the past (`expiresAt`), or the idempotency key was used for another request.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn assign(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    IdempotencyKeyHeader(key): IdempotencyKeyHeader,
    PreferWaitHeader(_mode): PreferWaitHeader,
    ValidatedJson(body): ValidatedJson<AssignUserRoleRequest>,
) -> Result<(StatusCode, WriteHeaders, Json<UserRoleResponse>), Problem> {
    let (user_role, receipt) = assign_user_role(&state, &caller, key, body).await?;
    let headers = created_headers(&receipt, USER_ROLES_PATH);
    Ok((
        write_status(&receipt, StatusCode::CREATED),
        headers,
        Json(UserRoleResponse::from(user_role)),
    ))
}

/// Reads an assignment.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 404 for an unknown or revoked assignment, 422
/// for an id that is not a UUID.
#[utoipa::path(
    get,
    path = "/user-roles/{id}",
    operation_id = "api_user_roles_id_get",
    tag = "iam",
    summary = "Retrieves a role assignment.",
    description = "Returns the assignment with the identifier, with the name of its role and its `ETag`. An assignment that has expired is still returned; a revoked one is not.",
    security(("bearerAuth" = [])),
    params(("id" = String, Path, format = Uuid, description = "Assignment identifier")),
    responses(
        (
            status = 200,
            description = "The assignment.",
            body = UserRoleResponse,
            headers(("etag" = String, description = "The version of the assignment in double quotes."))
        ),
        (status = 400, description = "Invalid identifier.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 404, description = "Assignment not found.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn get_one(
    State(state): State<IamState>,
    CallerPrincipal(_caller): CallerPrincipal,
    ApiPath(id): ApiPath<uuid::Uuid>,
) -> Result<([(HeaderName, String); 1], Json<UserRoleResponse>), Problem> {
    let user_role = find_user_role(&state, UserRoleId::from_uuid(Uuid::from_uuid(id)))
        .await?
        .ok_or(IamError::NotFound)?;
    let tag = etag(user_role.user_role.version);
    Ok(([(ETAG, tag)], Json(UserRoleResponse::from(user_role))))
}

/// Updates the expiry of an assignment.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 404 for an unknown or revoked assignment, 412
/// for a stale `If-Match`, 422 for an invalid expiry, an expiry in the past or a reused idempotency
/// key, 428 without `If-Match`, 500 when the storage fails.
#[utoipa::path(
    patch,
    path = "/user-roles/{id}",
    operation_id = "api_user_roles_id_patch",
    tag = "iam",
    summary = "Updates a role assignment.",
    description = "Sets, extends, shortens or clears the expiry of an assignment when `If-Match` holds the current `ETag`, increases the version, takes the next policy version and records `iam.user_role.updated`. `expiresAt` is required: a time in the future, or `null` to clear the expiry. A repeated `Idempotency-Key` with the same request within 24 hours returns the original result.",
    security(("bearerAuth" = [])),
    params(
        ("id" = String, Path, format = Uuid, description = "Assignment identifier"),
        ("If-Match" = String, Header, description = "The `ETag` of the version the update changes, such as `\"3\"`."),
        ("Idempotency-Key" = Option<String>, Header, description = "Makes the update safe to repeat for 24 hours; 1 to 255 visible ASCII characters."),
        ("Prefer" = Option<String>, Header, description = "What the write waits for: `wait=propagated` (the default of an update that sets an expiry or shortens it) also waits until every gateway pod enforces it or the Sync-Fence bound passes; `wait=published` returns once Kafka acknowledged the policy version, and is the default of an update that extends or clears the expiry.")
    ),
    request_body(content = UpdateUserRoleRequest, content_type = "application/json"),
    responses(
        (
            status = 200,
            description = "The assignment was updated.",
            body = UserRoleResponse,
            headers(
                ("etag" = String, description = "The new version of the assignment in double quotes."),
                ("iam-policy-version" = String, description = "The policy version that the change produced."),
                ("iam-policy-offset" = String, description = "The offset at which Kafka stored the `__head` record of the policy version; present when the change affected decisions and was acknowledged."),
                ("iam-propagation" = String, description = "`complete` when every gateway pod enforces the change, `bounded` when the Sync-Fence bound passed with a pod that did not answer; present when the write waited for Sync-Fence, which an update that sets an expiry or shortens it does unless `Prefer: wait=published` says otherwise."),
                ("iam-propagation-pods-acknowledged" = String, description = "The number of gateway pods that acknowledged; present with `iam-propagation`."),
                ("iam-propagation-pods-timed-out" = String, description = "The number of gateway pods that did not answer in time; present with `iam-propagation`.")
            )
        ),
        (
            status = 202,
            description = "The change is committed and its policy version was not acknowledged by Kafka within `PUBLISH_WAIT_TIMEOUT`; it may not be in force on the gateway yet.",
            body = UserRoleResponse,
            headers(
                ("etag" = String, description = "The new version of the assignment in double quotes."),
                ("iam-policy-version" = String, description = "The policy version that the change produced."),
                ("iam-propagation-status" = String, description = "`committed_pending_propagation`.")
            )
        ),
        (status = 400, description = "Invalid input.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 404, description = "Assignment not found or revoked.", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "`If-Match` is not the current version.", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "Request body too large.", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed: an invalid expiry (`expiresAt`), an expiry in the past, or the idempotency key was used for another request.", body = Problem, content_type = "application/problem+json"),
        (status = 428, description = "`If-Match` is missing.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn update(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    ApiPath(id): ApiPath<uuid::Uuid>,
    headers: VersionedWriteHeaders,
    ValidatedJson(body): ValidatedJson<UpdateUserRoleRequest>,
) -> Result<(StatusCode, WriteHeaders, Json<UserRoleResponse>), Problem> {
    let (user_role, receipt) = update_user_role(
        &state,
        &caller,
        UserRoleId::from_uuid(Uuid::from_uuid(id)),
        headers,
        body,
    )
    .await?;
    Ok((
        write_status(&receipt, StatusCode::OK),
        change_headers(&receipt),
        Json(UserRoleResponse::from(user_role)),
    ))
}

/// Revokes an assignment.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 404 for an unknown or already revoked
/// assignment, 412 for a stale `If-Match`, 400 for an id that is not a UUID, 422 for a reused
/// idempotency key, 428 without `If-Match`, 500 when the storage fails.
#[utoipa::path(
    delete,
    path = "/user-roles/{id}",
    operation_id = "api_user_roles_id_delete",
    tag = "iam",
    summary = "Revokes a role assignment.",
    description = "Revokes the assignment when `If-Match` holds the current `ETag`: it leaves the active listings at once, the next policy version is committed, and `iam.user_role.revoked` and an audit record are written in the same transaction. A repeated `Idempotency-Key` with the same request within 24 hours returns the original result.",
    security(("bearerAuth" = [])),
    params(
        ("id" = String, Path, format = Uuid, description = "Assignment identifier"),
        ("If-Match" = String, Header, description = "The `ETag` of the version the revocation ends, such as `\"3\"`."),
        ("Idempotency-Key" = Option<String>, Header, description = "Makes the revocation safe to repeat for 24 hours; 1 to 255 visible ASCII characters."),
        ("Prefer" = Option<String>, Header, description = "What the write waits for: `wait=propagated` (the default of a revocation, which removes access) waits until every gateway pod enforces it or the Sync-Fence bound passes; `wait=published` returns once Kafka acknowledged the policy version.")
    ),
    responses(
        (
            status = 204,
            description = "The assignment was revoked.",
            headers(
                ("etag" = String, description = "The final version of the assignment in double quotes."),
                ("iam-policy-version" = String, description = "The policy version that the change produced."),
                ("iam-policy-offset" = String, description = "The offset at which Kafka stored the `__head` record of the policy version; present when the change affected decisions and was acknowledged."),
                ("iam-propagation" = String, description = "`complete` when every gateway pod enforces the change, `bounded` when the Sync-Fence bound passed with a pod that did not answer; present when the write waited for Sync-Fence, which a revocation does unless `Prefer: wait=published` says otherwise."),
                ("iam-propagation-pods-acknowledged" = String, description = "The number of gateway pods that acknowledged; present with `iam-propagation`."),
                ("iam-propagation-pods-timed-out" = String, description = "The number of gateway pods that did not answer in time; present with `iam-propagation`.")
            )
        ),
        (
            status = 202,
            description = "The change is committed and its policy version was not acknowledged by Kafka within `PUBLISH_WAIT_TIMEOUT`; it may not be in force on the gateway yet.",
            headers(
                ("etag" = String, description = "The final version of the assignment in double quotes."),
                ("iam-policy-version" = String, description = "The policy version that the change produced."),
                ("iam-propagation-status" = String, description = "`committed_pending_propagation`.")
            )
        ),
        (status = 400, description = "Invalid identifier.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 404, description = "Assignment not found or already revoked.", body = Problem, content_type = "application/problem+json"),
        (status = 412, description = "`If-Match` is not the current version.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed, or the idempotency key was used for another request.", body = Problem, content_type = "application/problem+json"),
        (status = 428, description = "`If-Match` is missing.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn revoke(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    ApiPath(id): ApiPath<uuid::Uuid>,
    headers: VersionedWriteHeaders,
) -> Result<(StatusCode, WriteHeaders), Problem> {
    let receipt = revoke_user_role(
        &state,
        &caller,
        UserRoleId::from_uuid(Uuid::from_uuid(id)),
        headers,
    )
    .await?;
    Ok((
        write_status(&receipt, StatusCode::NO_CONTENT),
        change_headers(&receipt),
    ))
}

/// Lists assignments.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 422 for invalid parameters.
#[utoipa::path(
    get,
    path = "/user-roles",
    operation_id = "api_user_roles_get",
    tag = "iam",
    summary = "Retrieves the collection of role assignments.",
    description = "Returns one page of assignments that are not revoked in a stable order, with the `nextCursor` of the next page. Filters: `subjectKind`, `subjectId`, `roleId`, `projectId` and `includeExpired`, which lists assignments that have expired as well.",
    security(("bearerAuth" = [])),
    params(ListUserRolesParams),
    responses(
        (status = 200, description = "One page of assignments.", body = UserRolePageResponse),
        (status = 400, description = "Invalid query parameter.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 422, description = "Validation failed.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn list(
    State(state): State<IamState>,
    CallerPrincipal(_caller): CallerPrincipal,
    ValidatedQuery(params): ValidatedQuery<ListUserRolesParams>,
) -> Result<Json<UserRolePageResponse>, Problem> {
    Ok(Json(UserRolePageResponse::from(
        list_user_roles(&state, params).await?,
    )))
}

#[cfg(test)]
mod tests;
