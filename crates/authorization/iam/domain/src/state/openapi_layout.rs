//! The layout of the `OpenAPI` document of one service as a manifest and content-addressed chunks
//! (ADR 0033).

use crate::error::InvalidStateRecord;
use crate::port::policy_digest::PolicyDigest;
use crate::port::state_record_codec::StateRecordCodec;
use crate::state::key::{ChunkId, StateKey};
use crate::state::layout::MAX_CHUNK_BYTES;
use crate::state::model::{OpenApiDocumentChunk, OpenApiDocumentManifest, PolicyState};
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
        let (codec, digest) = ports;
        let mut states = Vec::new();
        let mut chunks = Vec::new();
        let mut rest = source.text;
        while !rest.is_empty() {
            let (state, encoded, remainder) = next_chunk(source, rest, codec, max_chunk_bytes)?;
            let id = digest.content_id(&encoded);
            states.push((
                StateKey::OpenApiChunk {
                    service: source.service.clone(),
                    document: source.document.clone(),
                    chunk: id.clone(),
                },
                state,
            ));
            chunks.push(id);
            rest = remainder;
        }
        states.insert(
            0,
            (
                StateKey::OpenApiManifest(source.service.clone()),
                PolicyState::OpenApiManifest(OpenApiDocumentManifest {
                    service: source.service.clone(),
                    document: source.document.clone(),
                    chunks,
                }),
            ),
        );
        Ok(Self { states })
    }

    /// The manifest first, then the chunks in the order of the text.
    #[must_use]
    pub fn states(&self) -> &[(StateKey, PolicyState)] {
        &self.states
    }
}

/// The longest piece at the start of `rest` whose encoded chunk fits `max_chunk_bytes`: its state,
/// its encoding and the text after it.
///
/// A piece starts at the largest character boundary within the limit and shrinks in proportion to
/// how far its encoding exceeds the limit; it gets strictly shorter every round, so the search ends.
fn next_chunk<'text>(
    source: OpenApiDocumentSource<'_>,
    rest: &'text str,
    codec: &dyn StateRecordCodec,
    max_chunk_bytes: usize,
) -> Result<(PolicyState, String, &'text str), InvalidStateRecord> {
    let mut take = rest.floor_char_boundary(max_chunk_bytes);
    loop {
        let (piece, remainder) = rest
            .split_at_checked(take)
            .ok_or(InvalidStateRecord::EntryTooLarge)?;
        if piece.is_empty() {
            return Err(InvalidStateRecord::EntryTooLarge);
        }
        let state = PolicyState::OpenApiChunk(OpenApiDocumentChunk {
            service: source.service.clone(),
            document: source.document.clone(),
            text: piece.to_owned(),
        });
        let encoded = codec.encode(&state)?;
        if encoded.len() <= max_chunk_bytes {
            return Ok((state, encoded, remainder));
        }
        let estimate = take
            .saturating_mul(max_chunk_bytes)
            .checked_div(encoded.len())
            .unwrap_or_default();
        take = rest.floor_char_boundary(estimate);
    }
}

#[cfg(test)]
mod tests;
