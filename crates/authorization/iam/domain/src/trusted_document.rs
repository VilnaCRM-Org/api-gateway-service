//! Trusted documents (ADR 0034, Epic 7): the GraphQL operations that administrators register so
//! that a client of a federated route sends only their hash.
//!
//! A hash is the lower-case hexadecimal sha256 of its document, so a hash always names exactly one
//! document. The sha256 is computed outside the domain through the
//! [`ContentHasher`](crate::ContentHasher) port.

use std::time::SystemTime;

use crate::error::InvalidTrustedDocument;
use crate::port::content_hasher::ContentHasher;
use crate::value_object::actor_ref::ActorRef;
use crate::value_object::content_hash::ContentHash;

/// The hash of a trusted document: 64 lower-case hexadecimal characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentHash(String);

impl DocumentHash {
    /// The number of characters of a hash.
    pub const LENGTH: usize = 64;

    /// Validates a hash.
    ///
    /// # Errors
    ///
    /// [`InvalidTrustedDocument::HashFormat`] unless `value` is [`Self::LENGTH`] lower-case
    /// hexadecimal characters.
    pub fn new(value: &str) -> Result<Self, InvalidTrustedDocument> {
        let hexadecimal = value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if value.len() == Self::LENGTH && hexadecimal {
            Ok(Self(value.to_owned()))
        } else {
            Err(InvalidTrustedDocument::HashFormat)
        }
    }

    /// The hash.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<ContentHash> for DocumentHash {
    /// The lower-case hexadecimal form of a sha256.
    fn from(hash: ContentHash) -> Self {
        Self(hash.to_string())
    }
}

impl std::fmt::Display for DocumentHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The client that registered a trusted document: 1 to 64 characters of `a` to `z`, `0` to `9`
/// and `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientName(String);

impl ClientName {
    /// The longest client name, in characters.
    pub const MAX_CHARS: usize = 64;

    /// Validates a client name.
    ///
    /// # Errors
    ///
    /// [`InvalidTrustedDocument::ClientNameLength`] for an empty name or one above
    /// [`Self::MAX_CHARS`] characters, [`InvalidTrustedDocument::ClientNamePattern`] for any other
    /// character.
    pub fn new(value: &str) -> Result<Self, InvalidTrustedDocument> {
        if value.is_empty() || value.chars().count() > Self::MAX_CHARS {
            return Err(InvalidTrustedDocument::ClientNameLength);
        }
        if value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            Ok(Self(value.to_owned()))
        } else {
            Err(InvalidTrustedDocument::ClientNamePattern)
        }
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ClientName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The values an administrator sends to register a trusted document, not yet validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDocumentDraft<'a> {
    /// The claimed sha256 of the document, in lower-case hexadecimal.
    pub hash: &'a str,
    /// The client that sends the document.
    pub client_name: &'a str,
    /// The document text.
    pub document: String,
}

/// The stored state of a trusted document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDocumentParts {
    /// The sha256 of the document; one document per hash.
    pub hash: DocumentHash,
    /// The client that sends the document.
    pub client_name: ClientName,
    /// The document text, at most [`TrustedDocument::MAX_DOCUMENT_BYTES`].
    pub document: String,
    /// Who registered it.
    pub created_by: ActorRef,
    /// When it was registered (from the `Clock` port).
    pub created_at: SystemTime,
}

/// A GraphQL document registered under its sha256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedDocument {
    parts: TrustedDocumentParts,
}

impl TrustedDocument {
    /// The largest document, in bytes: 64 KiB.
    pub const MAX_DOCUMENT_BYTES: usize = 65_536;

    /// Registers the document of `draft` by `created_by` at `at` (from the `Clock` port), after
    /// `hasher` confirmed that the hash is its sha256.
    ///
    /// # Errors
    ///
    /// [`InvalidTrustedDocument::HashFormat`], the client-name violations of [`ClientName::new`],
    /// [`InvalidTrustedDocument::DocumentLength`] above [`Self::MAX_DOCUMENT_BYTES`] and
    /// [`InvalidTrustedDocument::HashMismatch`] when the hash is not the sha256 of the document;
    /// each names its property through [`InvalidTrustedDocument::property_path`].
    pub fn register(
        draft: TrustedDocumentDraft<'_>,
        created_by: ActorRef,
        at: SystemTime,
        hasher: &dyn ContentHasher,
    ) -> Result<Self, InvalidTrustedDocument> {
        let hash = DocumentHash::new(draft.hash)?;
        let client_name = ClientName::new(draft.client_name)?;
        if draft.document.len() > Self::MAX_DOCUMENT_BYTES {
            return Err(InvalidTrustedDocument::DocumentLength);
        }
        if DocumentHash::from(hasher.hash(draft.document.as_bytes())) != hash {
            return Err(InvalidTrustedDocument::HashMismatch);
        }
        Ok(Self::restore(TrustedDocumentParts {
            hash,
            client_name,
            document: draft.document,
            created_by,
            created_at: at,
        }))
    }

    /// Rebuilds a stored trusted document.
    #[must_use]
    pub const fn restore(parts: TrustedDocumentParts) -> Self {
        Self { parts }
    }

    /// The state of the trusted document.
    #[must_use]
    pub const fn parts(&self) -> &TrustedDocumentParts {
        &self.parts
    }
}

#[cfg(test)]
mod tests;
