//! The active supergraph in the policy state (ADR 0034).
//!
//! A manifest and content-addressed chunks of at most [`MAX_CHUNK_BYTES`] are written in the
//! transaction and policy version of the change that activates the supergraph, and a gateway
//! snapshot assembles the supergraph from them.

use std::sync::Arc;

use crate::error::InvalidStateRecord;
use crate::federation::supergraph::MAX_SUPERGRAPH_BYTES;
use crate::port::content_hasher::ContentHasher;
use crate::port::policy_digest::PolicyDigest;
use crate::port::state_record_codec::StateRecordCodec;
use crate::state::key::{ChunkId, StateKey};
use crate::state::layout::MAX_CHUNK_BYTES;
use crate::state::model::PolicyState;
use crate::state::text_chunks;

pub use bindings::SubgraphBindings;

mod bindings;

/// The state of `supergraph/manifest`: the hash of the active supergraph, its chunks and the
/// bindings of its graphs to gateway upstreams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupergraphManifest {
    /// The sha256 of the whole supergraph SDL, in lower-case hexadecimal.
    pub supergraph: ChunkId,
    /// The chunks that hold the SDL, in order.
    pub chunks: Vec<ChunkId>,
    /// The upstream and the path of every bound graph (Story 8.4); a manifest written before the
    /// bindings existed has none, so every graph of it is unbound.
    pub bindings: SubgraphBindings,
}

/// The state of `supergraph/<hash>/<chunk>`: one piece of the supergraph SDL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupergraphChunk {
    /// The sha256 of the whole supergraph the chunk belongs to.
    pub supergraph: ChunkId,
    /// The text of the chunk: a piece of the SDL that ends on a character boundary. Shared, so a
    /// supergraph of one chunk is held once by the record and by the snapshot.
    pub text: Arc<str>,
}

/// The supergraph that a gateway snapshot holds: the SDL its manifest and chunks give, verified
/// against its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedSupergraph {
    /// The sha256 of the SDL, in lower-case hexadecimal.
    pub hash: ChunkId,
    /// The supergraph SDL.
    pub text: Arc<str>,
}

impl SupergraphManifest {
    /// The supergraph that `chunks`, the chunks the manifest lists in its order, hold.
    ///
    /// A supergraph of one chunk shares the text of that chunk.
    ///
    /// # Errors
    ///
    /// [`InvalidStateRecord::SupergraphTooLarge`] when the SDL exceeds [`MAX_SUPERGRAPH_BYTES`] and
    /// [`InvalidStateRecord::SupergraphDigest`] when it does not hash to the hash of the manifest
    /// or the number of chunks is not the one the manifest lists.
    pub fn assemble(
        &self,
        chunks: &[&SupergraphChunk],
        hasher: &dyn ContentHasher,
    ) -> Result<PublishedSupergraph, InvalidStateRecord> {
        if chunks.len() != self.chunks.len() {
            return Err(InvalidStateRecord::SupergraphDigest);
        }
        let length = chunks
            .iter()
            .map(|chunk| chunk.text.len())
            .fold(0_usize, usize::saturating_add);
        if length > MAX_SUPERGRAPH_BYTES {
            return Err(InvalidStateRecord::SupergraphTooLarge);
        }
        let text = match chunks {
            [only] => Arc::clone(&only.text),
            _ => Arc::from(chunks.iter().map(|chunk| &*chunk.text).collect::<String>()),
        };
        if hasher.hash(text.as_bytes()).to_string() != self.supergraph.as_str() {
            return Err(InvalidStateRecord::SupergraphDigest);
        }
        Ok(PublishedSupergraph {
            hash: self.supergraph.clone(),
            text,
        })
    }
}

/// The manifest and the chunks of the active supergraph.
///
/// The SDL is cut on character boundaries into pieces whose encoded chunk holds at most
/// [`MAX_CHUNK_BYTES`]. A chunk is addressed by the hash of its encoding, so a supergraph that does
/// not change keeps its keys and is not written again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupergraphLayout {
    states: Vec<(StateKey, PolicyState)>,
}

impl SupergraphLayout {
    /// The layout of the supergraph `text` whose sha256 is `supergraph`, in chunks of at most
    /// [`MAX_CHUNK_BYTES`].
    ///
    /// # Errors
    ///
    /// The errors of [`Self::build_bounded`].
    pub fn build(
        supergraph: &ChunkId,
        text: &str,
        ports: (&dyn StateRecordCodec, &dyn PolicyDigest),
    ) -> Result<Self, InvalidStateRecord> {
        Self::build_bounded(supergraph, text, ports, MAX_CHUNK_BYTES)
    }

    /// The layout of the supergraph `text` in chunks of at most `max_chunk_bytes`.
    ///
    /// # Errors
    ///
    /// [`InvalidStateRecord::EntryTooLarge`] when not even one character fits a chunk, and the
    /// error of the codec when a chunk cannot be encoded.
    pub fn build_bounded(
        supergraph: &ChunkId,
        text: &str,
        ports: (&dyn StateRecordCodec, &dyn PolicyDigest),
        max_chunk_bytes: usize,
    ) -> Result<Self, InvalidStateRecord> {
        let chunk = |piece: &str| {
            PolicyState::SupergraphChunk(SupergraphChunk {
                supergraph: supergraph.clone(),
                text: Arc::from(piece),
            })
        };
        let pieces = text_chunks::split(text, ports, max_chunk_bytes, &chunk)?;
        let manifest = PolicyState::SupergraphManifest(SupergraphManifest {
            supergraph: supergraph.clone(),
            chunks: pieces.iter().map(|(id, _state)| id.clone()).collect(),
            bindings: SubgraphBindings::default(),
        });
        let chunks = pieces.into_iter().map(|(chunk, state)| {
            let key = StateKey::SupergraphChunk {
                supergraph: supergraph.clone(),
                chunk,
            };
            (key, state)
        });
        let states = std::iter::once((StateKey::SupergraphManifest, manifest))
            .chain(chunks)
            .collect();
        Ok(Self { states })
    }

    /// The same layout whose manifest carries `bindings`; the chunks stay as they are.
    #[must_use]
    pub fn with_bindings(mut self, bindings: SubgraphBindings) -> Self {
        if let Some((_key, PolicyState::SupergraphManifest(manifest))) = self.states.first_mut() {
            manifest.bindings = bindings;
        }
        self
    }

    /// The manifest first, then the chunks in the order of the text.
    #[must_use]
    pub fn states(&self) -> &[(StateKey, PolicyState)] {
        &self.states
    }
}

#[cfg(test)]
mod tests;
