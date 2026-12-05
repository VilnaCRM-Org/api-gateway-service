//! SHA-256 implementation of the content hasher port.

use iam_domain::{ContentHash, ContentHasher};
use sha2::{Digest as _, Sha256};

/// Hashes content, such as a trusted document, with SHA-256.
#[derive(Debug, Default, Clone, Copy)]
pub struct Sha256ContentHasher;

impl ContentHasher for Sha256ContentHasher {
    fn hash(&self, content: &[u8]) -> ContentHash {
        ContentHash::from_bytes(Sha256::digest(content).into())
    }
}

#[cfg(test)]
mod tests;
