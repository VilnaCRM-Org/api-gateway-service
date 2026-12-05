//! The data of the trusted-document operations: the request body, the responses and the list
//! parameters, shared by the REST handlers and the GraphQL resolvers (ADR 0034, FR-22).

use iam_domain::{DocumentHash, TrustedDocumentParts};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use validator::Validate;

use crate::error::IamError;
use crate::http::dto::DEFAULT_PAGE_SIZE;
use crate::query::list_trusted_documents::{ListTrustedDocumentsQuery, TrustedDocumentPage};

/// The hash of a path, an argument or a cursor named by `property`.
///
/// # Errors
///
/// [`IamError::Invalid`] with a violation of `property` unless the text is 64 lower-case
/// hexadecimal characters.
pub(crate) fn parse_hash(text: &str, property: &str) -> Result<DocumentHash, IamError> {
    DocumentHash::new(text)
        .map_err(|error| IamError::invalid_property(property, &error.to_string(), error.code()))
}

/// Body of the trusted-document registration operation.
#[derive(Debug, Clone, Deserialize, ToSchema, Validate)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(as = RegisterTrustedDocumentRequest)]
pub struct RegisterTrustedDocumentRequest {
    /// The GraphQL document: an executable document of at most 65,536 bytes, depth 15 and 500
    /// coordinates, whose sha256 is the hash of the path.
    #[schema(max_length = 65536, example = "query Me { me { id } }")]
    pub document: String,
    /// The client that sends the document: 1 to 64 characters of `a` to `z`, `0` to `9` and `-`.
    #[schema(
        min_length = 1,
        max_length = 64,
        pattern = "^[a-z0-9-]+$",
        example = "web-app"
    )]
    pub client_name: String,
}

/// A trusted document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = TrustedDocument)]
pub struct TrustedDocumentResponse {
    /// The lower-case hexadecimal sha256 of the document.
    #[schema(
        min_length = 64,
        max_length = 64,
        pattern = "^[0-9a-f]{64}$",
        example = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    )]
    pub hash: String,
    /// The client that sends the document.
    #[schema(example = "web-app")]
    pub client_name: String,
    /// The GraphQL document.
    pub document: String,
    /// Who registered the document: `user:{id}`, `service:{name}` or `system:{component}`.
    #[schema(example = "user:0190f2a8-7b3c-7d4e-8f10-1234567890ab")]
    pub created_by: String,
    /// When the document was registered, as an RFC 3339 UTC time.
    #[schema(format = DateTime, example = "2026-12-05T10:15:30.123456Z")]
    pub created_at: String,
}

impl From<TrustedDocumentParts> for TrustedDocumentResponse {
    fn from(document: TrustedDocumentParts) -> Self {
        Self {
            hash: document.hash.to_string(),
            client_name: document.client_name.to_string(),
            document: document.document,
            created_by: document.created_by.to_string(),
            created_at: humantime::format_rfc3339_micros(document.created_at).to_string(),
        }
    }
}

/// One page of trusted documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = TrustedDocumentPage)]
pub struct TrustedDocumentPageResponse {
    /// The trusted documents of the page, in the order of their hashes.
    pub items: Vec<TrustedDocumentResponse>,
    /// The `after` value of the next page; absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl From<TrustedDocumentPage> for TrustedDocumentPageResponse {
    fn from(page: TrustedDocumentPage) -> Self {
        Self {
            items: page
                .documents
                .into_iter()
                .map(TrustedDocumentResponse::from)
                .collect(),
            next_cursor: page.next_after.map(|hash| hash.to_string()),
        }
    }
}

/// The result of a trusted-document removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = RemovedTrustedDocument)]
pub struct RemovedTrustedDocumentResponse {
    /// The hash of the removed document.
    #[schema(min_length = 64, max_length = 64, pattern = "^[0-9a-f]{64}$")]
    pub hash: String,
}

impl From<&DocumentHash> for RemovedTrustedDocumentResponse {
    fn from(hash: &DocumentHash) -> Self {
        Self {
            hash: hash.to_string(),
        }
    }
}

/// Query parameters of the trusted-document list; `limit` is signed so that a negative value is a
/// 422, not a parse error.
#[derive(Debug, Clone, Deserialize, IntoParams, Validate)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListTrustedDocumentsParams {
    /// The largest number of trusted documents of the page.
    #[param(minimum = 1, maximum = 100, default = 30)]
    #[validate(range(min = 1, max = 100, message = "This value must be between 1 and 100."))]
    pub limit: i32,
    /// The `nextCursor` of the previous page; absent for the first page.
    #[param(pattern = "^[0-9a-f]{64}$")]
    pub after: Option<String>,
}

impl Default for ListTrustedDocumentsParams {
    fn default() -> Self {
        Self {
            limit: DEFAULT_PAGE_SIZE,
            after: None,
        }
    }
}

impl ListTrustedDocumentsParams {
    /// The query for these parameters; call it after validation, which makes `limit` positive.
    ///
    /// # Errors
    ///
    /// [`IamError::Invalid`] with a violation of `after` for a cursor that is not a hash.
    pub fn into_query(self) -> Result<ListTrustedDocumentsQuery, IamError> {
        let after = self
            .after
            .as_deref()
            .map(|text| parse_hash(text, "after"))
            .transpose()?;
        Ok(ListTrustedDocumentsQuery {
            limit: self.limit.unsigned_abs(),
            after,
        })
    }
}

#[cfg(test)]
mod tests;
