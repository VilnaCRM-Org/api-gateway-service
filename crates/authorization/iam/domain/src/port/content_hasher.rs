//! Port that hashes content for content addressing.

use crate::value_object::content_hash::ContentHash;

/// Computes the sha256 of content, such as a trusted document, outside the domain (the domain has
/// no crypto).
///
/// The hash is a one-way function of the bytes and nothing else: equal bytes give equal hashes on
/// every pod and in every release.
pub trait ContentHasher: std::fmt::Debug + Send + Sync {
    /// The sha256 of `content`.
    fn hash(&self, content: &[u8]) -> ContentHash;
}
