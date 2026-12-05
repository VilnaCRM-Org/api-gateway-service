//! REST handlers of the trusted documents, and the use-case calls that the GraphQL resolvers share
//! (ADR 0034, Epic 7, FR-22).
//!
//! A handler takes the IAM state and the problem-aware extractors only (`ApiPath`,
//! `ValidatedQuery`, `ValidatedJson` and the IAM extractor `CallerPrincipal`); the test of the
//! `handler` module checks every handler against that rule.

pub mod dto;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use iam_domain::{ChangeId, DocumentHash, TrustedDocumentParts};
use shared_application::http::{ApiPath, Problem, ValidatedJson, ValidatedQuery};

use self::dto::{
    ListTrustedDocumentsParams, RegisterTrustedDocumentRequest, RemovedTrustedDocumentResponse,
    TrustedDocumentPageResponse, TrustedDocumentResponse, parse_hash,
};
use super::IamState;
use super::extract::CallerPrincipal;
use crate::command::register_trusted_document::RegisterTrustedDocumentCommand;
use crate::command::remove_trusted_document::RemoveTrustedDocumentCommand;
use crate::error::IamError;
use crate::principal::Principal;
use crate::query::get_trusted_document::GetTrustedDocumentQuery;
use crate::query::list_trusted_documents::TrustedDocumentPage;

/// The property that names the hash of a path or an argument.
const HASH_PROPERTY: &str = "hash";

/// What a registration answered: the stored document and whether this request registered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Registration {
    /// The stored document.
    pub document: TrustedDocumentParts,
    /// Whether the request registered the document; false when the hash was registered before.
    pub created: bool,
}

/// The stored document with the hash, none for an unknown hash.
async fn find(
    state: &IamState,
    hash: DocumentHash,
) -> Result<Option<TrustedDocumentParts>, Problem> {
    Ok(state
        .query_bus
        .ask(GetTrustedDocumentQuery { hash })
        .await?)
}

/// Registers the document of `request` under `hash` as `caller`; REST and GraphQL share it.
///
/// A hash that was registered before answers its stored document without a write. The document
/// is read back, because a command returns no data.
///
/// # Errors
///
/// The problem of a refused request: 422 for a value that breaks its rule (the hash, the client
/// name or the document, which must be an executable GraphQL document within the limits of the
/// decision API), 409 beyond the limit of registered documents, 500 for a storage failure.
pub(crate) async fn register_trusted_document(
    state: &IamState,
    caller: &Principal,
    hash: &str,
    request: RegisterTrustedDocumentRequest,
) -> Result<Registration, Problem> {
    let known = match DocumentHash::new(hash) {
        Ok(parsed) => find(state, parsed).await?.is_some(),
        Err(_invalid) => false,
    };
    let command = RegisterTrustedDocumentCommand {
        change_id: ChangeId::from_uuid(state.uuid_generator.generate()),
        actor: caller.actor(),
        hash: hash.to_owned(),
        client_name: request.client_name,
        document: request.document,
    };
    state.command_bus.dispatch(command).await?;
    let stored = find(state, parse_hash(hash, HASH_PROPERTY)?)
        .await?
        .ok_or(IamError::NotFound)?;
    Ok(Registration {
        document: stored,
        created: !known,
    })
}

/// Removes the trusted document with the hash as `caller`; REST and GraphQL share it.
///
/// # Errors
///
/// The problem of a refused request: 422 for a hash that is not 64 lower-case hexadecimal
/// characters, 404 for an unknown hash, 500 for a storage failure.
pub(crate) async fn remove_trusted_document(
    state: &IamState,
    caller: &Principal,
    hash: &str,
) -> Result<DocumentHash, Problem> {
    let hash = parse_hash(hash, HASH_PROPERTY)?;
    let command = RemoveTrustedDocumentCommand {
        change_id: ChangeId::from_uuid(state.uuid_generator.generate()),
        actor: caller.actor(),
        hash: hash.clone(),
    };
    state.command_bus.dispatch(command).await?;
    Ok(hash)
}

/// One page of trusted documents for validated parameters.
///
/// # Errors
///
/// The 422 problem of an invalid cursor, the 500 problem of a storage failure.
pub(crate) async fn list_trusted_documents(
    state: &IamState,
    params: ListTrustedDocumentsParams,
) -> Result<TrustedDocumentPage, Problem> {
    Ok(state.query_bus.ask(params.into_query()?).await?)
}

/// Registers a trusted document.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without `iam:trusted-document:write`, 409
/// beyond 10,000 registered documents, 422 for an invalid hash, client name or document, 500 when
/// the storage fails.
#[utoipa::path(
    put,
    path = "/trusted-documents/{hash}",
    operation_id = "api_trusted_documents_hash_put",
    tag = "iam",
    summary = "Registers a trusted document.",
    description = "Registers the GraphQL document under its sha256 `hash` for the client `clientName`, so that a client of a federated route can send the hash instead of the document, and records an audit record that names the hash. The document must be an executable GraphQL document within the limits of the decision API: 65,536 bytes, depth 15 and 500 coordinates. A hash that is registered already answers 200 with the stored document and changes nothing. At most 10,000 documents are registered; a new one beyond answers 409. Needs `iam:trusted-document:write`.",
    security(("bearerAuth" = [])),
    params(("hash" = String, Path, description = "The lower-case hexadecimal sha256 of the document: 64 characters.")),
    request_body(content = RegisterTrustedDocumentRequest, content_type = "application/json"),
    responses(
        (status = 200, description = "The hash was registered already; the stored document.", body = TrustedDocumentResponse),
        (status = 201, description = "The document was registered.", body = TrustedDocumentResponse),
        (status = 400, description = "Invalid input.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 409, description = "10,000 documents are registered already.", body = Problem, content_type = "application/problem+json"),
        (status = 413, description = "Request body too large.", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Validation failed: the hash, the client name or the document breaks its rule, or the hash is not the sha256 of the document.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn register(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    ApiPath(hash): ApiPath<String>,
    ValidatedJson(body): ValidatedJson<RegisterTrustedDocumentRequest>,
) -> Result<(StatusCode, Json<TrustedDocumentResponse>), Problem> {
    let registration = register_trusted_document(&state, &caller, &hash, body).await?;
    let status = if registration.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(TrustedDocumentResponse::from(registration.document)),
    ))
}

/// Removes a trusted document.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without `iam:trusted-document:write`, 404 for
/// an unknown hash, 422 for a hash that is not 64 lower-case hexadecimal characters, 500 when the
/// storage fails.
#[utoipa::path(
    delete,
    path = "/trusted-documents/{hash}",
    operation_id = "api_trusted_documents_hash_delete",
    tag = "iam",
    summary = "Removes a trusted document.",
    description = "Removes the trusted document with the hash and records an audit record that names the hash; a client can no longer send the hash instead of the document. Needs `iam:trusted-document:write`.",
    security(("bearerAuth" = [])),
    params(("hash" = String, Path, description = "The lower-case hexadecimal sha256 of the document: 64 characters.")),
    responses(
        (status = 200, description = "The document was removed.", body = RemovedTrustedDocumentResponse),
        (status = 400, description = "Invalid input.", body = Problem, content_type = "application/problem+json"),
        (
            status = 401,
            description = "The caller presented no valid bearer token.",
            body = Problem,
            content_type = "application/problem+json",
            headers(("www-authenticate" = String, description = "The `Bearer` challenge."))
        ),
        (status = 404, description = "No document has the hash.", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "The hash is not 64 lower-case hexadecimal characters.", body = Problem, content_type = "application/problem+json"),
        (status = "default", description = "Problem response.", body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn remove(
    State(state): State<IamState>,
    CallerPrincipal(caller): CallerPrincipal,
    ApiPath(hash): ApiPath<String>,
) -> Result<Json<RemovedTrustedDocumentResponse>, Problem> {
    let removed = remove_trusted_document(&state, &caller, &hash).await?;
    Ok(Json(RemovedTrustedDocumentResponse::from(&removed)))
}

/// Lists the trusted documents.
///
/// # Errors
///
/// A problem document: 401 without a valid token, 403 without `iam:trusted-document:read`, 422 for
/// invalid parameters.
#[utoipa::path(
    get,
    path = "/trusted-documents",
    operation_id = "api_trusted_documents_get",
    tag = "iam",
    summary = "Retrieves the collection of trusted documents.",
    description = "Returns one page of trusted documents in the order of their hashes, with the `nextCursor` of the next page. Needs `iam:trusted-document:read`.",
    security(("bearerAuth" = [])),
    params(ListTrustedDocumentsParams),
    responses(
        (status = 200, description = "One page of trusted documents.", body = TrustedDocumentPageResponse),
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
    ValidatedQuery(params): ValidatedQuery<ListTrustedDocumentsParams>,
) -> Result<Json<TrustedDocumentPageResponse>, Problem> {
    Ok(Json(TrustedDocumentPageResponse::from(
        list_trusted_documents(&state, params).await?,
    )))
}

#[cfg(test)]
mod tests;
