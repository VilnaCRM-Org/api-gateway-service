//! The layout of the `OpenAPI` document of one service as a manifest and content-addressed chunks
//! (ADR 0033).

use crate::error::InvalidStateRecord;
use crate::port::policy_digest::PolicyDigest;
use crate::port::state_record_codec::StateRecordCodec;
use crate::state::key::{ChunkId, StateKey};
use crate::state::layout::MAX_CHUNK_BYTES;
use crate::state::model::{OpenApiDocumentChunk, OpenApiDocumentManifest, PolicyState};
use crate::state::text_chunks;
use crate::value_object::service_name::ServiceName;

/// The manifest and the chunks of the `OpenAPI` document a service publishes.
///
/// The text is cut on character boundaries into pieces whose encoded chunk holds at most
/// [`MAX_CHUNK_BYTES`]. A chunk is addressed by the hash of its encoding, so a document that does
/// not change keeps its keys and is not written again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiDocumentLayout {
    states: Vec<(StateKey, PolicyState)>,
}

/// What the layout of one document is built from.
#[derive(Debug, Clone, Copy)]
pub struct OpenApiDocumentSource<'text> {
    /// The service that publishes the document.
    pub service: &'text ServiceName,
    /// The content hash of the whole document.
    pub document: &'text ChunkId,
    /// The text of the document.
    pub text: &'text str,
}

impl OpenApiDocumentLayout {
    /// The layout of `source`, in chunks of at most [`MAX_CHUNK_BYTES`].
    ///
    /// # Errors
    ///
    /// The errors of [`Self::build_bounded`].
    pub fn build(
        source: OpenApiDocumentSource<'_>,
        ports: (&dyn StateRecordCodec, &dyn PolicyDigest),
    ) -> Result<Self, InvalidStateRecord> {
        Self::build_bounded(source, ports, MAX_CHUNK_BYTES)
    }

    /// The layout of `source` in chunks of at most `max_chunk_bytes`.
    ///
    /// # Errors
    ///
    /// [`InvalidStateRecord::EntryTooLarge`] when not even one character fits a chunk, and the
    /// error of the codec when a chunk cannot be encoded.
    pub fn build_bounded(
        source: OpenApiDocumentSource<'_>,
        ports: (&dyn StateRecordCodec, &dyn PolicyDigest),
        max_chunk_bytes: usize,
    ) -> Result<Self, InvalidStateRecord> {
        let chunk = |piece: &str| {
            PolicyState::OpenApiChunk(OpenApiDocumentChunk {
                service: source.service.clone(),
                document: source.document.clone(),
                text: piece.to_owned(),
            })
        };
        let pieces = text_chunks::split(source.text, ports, max_chunk_bytes, &chunk)?;
        let chunks = pieces.iter().map(|(id, _state)| id.clone()).collect();
        let manifest = (
            StateKey::OpenApiManifest(source.service.clone()),
            PolicyState::OpenApiManifest(OpenApiDocumentManifest {
                service: source.service.clone(),
                document: source.document.clone(),
                chunks,
            }),
        );
        let states = std::iter::once(manifest)
            .chain(pieces.into_iter().map(|(id, state)| {
                let key = StateKey::OpenApiChunk {
                    service: source.service.clone(),
                    document: source.document.clone(),
                    chunk: id,
                };
                (key, state)
            }))
            .collect();
        Ok(Self { states })
    }

    /// The manifest first, then the chunks in the order of the text.
    #[must_use]
    pub fn states(&self) -> &[(StateKey, PolicyState)] {
        &self.states
    }
}

#[cfg(test)]
mod tests;
