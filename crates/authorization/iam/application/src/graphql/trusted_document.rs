//! GraphQL objects, inputs and resolvers of the trusted documents (ADR 0034, Epic 7, FR-22).
//!
//! The resolvers share the use-case calls and the DTOs of the REST handlers, so both transports
//! apply one set of rules (ADR 0021).

use async_graphql::{Context, InputObject, SimpleObject};
use shared_application::http::Problem;
use validator::Validate as _;

use super::{require_caller, state};
use crate::http::dto::DEFAULT_PAGE_SIZE;
use crate::http::trusted_document::dto::{
    ListTrustedDocumentsParams, RegisterTrustedDocumentRequest, RemovedTrustedDocumentResponse,
    TrustedDocumentPageResponse, TrustedDocumentResponse,
};
use crate::http::trusted_document::{
    list_trusted_documents, register_trusted_document, remove_trusted_document,
};

/// Input of the trusted-document registration mutation.
#[derive(Debug, InputObject)]
#[graphql(name = "RegisterTrustedDocumentInput")]
pub struct RegisterTrustedDocumentInput {
    /// The lower-case hexadecimal sha256 of the document: 64 characters.
    pub hash: String,
    /// The client that sends the document: 1 to 64 characters of `a` to `z`, `0` to `9` and `-`.
    pub client_name: String,
    /// The GraphQL document: an executable document of at most 65,536 bytes, depth 15 and 500 coordinates.
    pub document: String,
}

/// Input of the trusted-document removal mutation.
#[derive(Debug, InputObject)]
#[graphql(name = "RemoveTrustedDocumentInput")]
pub struct RemoveTrustedDocumentInput {
    /// The lower-case hexadecimal sha256 of the document: 64 characters.
    pub hash: String,
}

/// A trusted document.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "TrustedDocument")]
pub struct TrustedDocumentObject {
    /// The lower-case hexadecimal sha256 of the document.
    pub hash: String,
    /// The client that sends the document.
    pub client_name: String,
    /// The GraphQL document.
    pub document: String,
    /// Who registered the document: `user:{id}`, `service:{name}` or `system:{component}`.
    pub created_by: String,
    /// When the document was registered, as an RFC 3339 UTC time.
    pub created_at: String,
}

impl From<TrustedDocumentResponse> for TrustedDocumentObject {
    fn from(response: TrustedDocumentResponse) -> Self {
        Self {
            hash: response.hash,
            client_name: response.client_name,
            document: response.document,
            created_by: response.created_by,
            created_at: response.created_at,
        }
    }
}

/// One page of trusted documents.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "TrustedDocumentPage")]
pub struct TrustedDocumentPageObject {
    /// The trusted documents of the page, in the order of their hashes.
    pub items: Vec<TrustedDocumentObject>,
    /// The `after` value of the next page; null on the last page.
    pub next_cursor: Option<String>,
}

impl From<TrustedDocumentPageResponse> for TrustedDocumentPageObject {
    fn from(page: TrustedDocumentPageResponse) -> Self {
        Self {
            items: page
                .items
                .into_iter()
                .map(TrustedDocumentObject::from)
                .collect(),
            next_cursor: page.next_cursor,
        }
    }
}

/// The result of a trusted-document removal.
#[derive(Debug, Clone, PartialEq, Eq, SimpleObject)]
#[graphql(name = "RemovedTrustedDocument")]
pub struct RemovedTrustedDocumentObject {
    /// The hash of the removed document.
    pub hash: String,
}

impl From<RemovedTrustedDocumentResponse> for RemovedTrustedDocumentObject {
    fn from(response: RemovedTrustedDocumentResponse) -> Self {
        Self {
            hash: response.hash,
        }
    }
}

/// Registers a trusted document as the caller of the request.
pub(super) async fn register_trusted_document_field(
    ctx: &Context<'_>,
    input: RegisterTrustedDocumentInput,
) -> Result<TrustedDocumentObject, Problem> {
    let caller = require_caller(ctx)?;
    let request = RegisterTrustedDocumentRequest {
        document: input.document,
        client_name: input.client_name,
    };
    request.validate()?;
    let registration = register_trusted_document(state(ctx)?, caller, &input.hash, request).await?;
    Ok(TrustedDocumentObject::from(TrustedDocumentResponse::from(
        registration.document,
    )))
}

/// Removes a trusted document as the caller of the request.
pub(super) async fn remove_trusted_document_field(
    ctx: &Context<'_>,
    input: RemoveTrustedDocumentInput,
) -> Result<RemovedTrustedDocumentObject, Problem> {
    let caller = require_caller(ctx)?;
    let removed = remove_trusted_document(state(ctx)?, caller, &input.hash).await?;
    Ok(RemovedTrustedDocumentObject::from(
        RemovedTrustedDocumentResponse::from(&removed),
    ))
}

/// Reads one page of trusted documents.
pub(super) async fn trusted_documents_field(
    ctx: &Context<'_>,
    first: Option<i32>,
    after: Option<String>,
) -> Result<TrustedDocumentPageObject, Problem> {
    require_caller(ctx)?;
    let params = ListTrustedDocumentsParams {
        limit: first.unwrap_or(DEFAULT_PAGE_SIZE),
        after,
    };
    params.validate()?;
    let page = list_trusted_documents(state(ctx)?, params).await?;
    Ok(TrustedDocumentPageObject::from(
        TrustedDocumentPageResponse::from(page),
    ))
}

#[cfg(test)]
mod tests;
