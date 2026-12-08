//! Cuts a text into content-addressed chunks whose encoded record fits a size: the layout of the
//! `OpenAPI` documents (ADR 0033) and of the supergraph (ADR 0034).

use crate::error::InvalidStateRecord;
use crate::port::policy_digest::PolicyDigest;
use crate::port::state_record_codec::StateRecordCodec;
use crate::state::key::ChunkId;
use crate::state::model::PolicyState;

/// The most rounds the search for one chunk takes. The proportional shrink of [`next_chunk`] fits a
/// piece within a few rounds, so the cap only bounds a codec whose encoding never fits.
const MAX_ROUNDS: usize = 64;

/// The chunks of `text` in the order of the text, each with its content address: the state that
/// `chunk` makes of a piece, cut on character boundaries so that its encoding holds at most
/// `max_chunk_bytes`.
///
/// # Errors
///
/// [`InvalidStateRecord::EntryTooLarge`] when not even one character fits a chunk, and the error
/// of the codec when a chunk cannot be encoded.
pub(crate) fn split(
    text: &str,
    ports: (&dyn StateRecordCodec, &dyn PolicyDigest),
    max_chunk_bytes: usize,
    chunk: &dyn Fn(&str) -> PolicyState,
) -> Result<Vec<(ChunkId, PolicyState)>, InvalidStateRecord> {
    let (codec, digest) = ports;
    let mut chunks = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (state, encoded, remainder) = next_chunk(rest, codec, max_chunk_bytes, chunk)?;
        chunks.push((digest.content_id(&encoded), state));
        rest = remainder;
    }
    Ok(chunks)
}

/// The longest piece at the start of `rest` whose encoded chunk fits `max_chunk_bytes`: its state,
/// its encoding and the text after it.
///
/// A piece starts at the largest character boundary within the limit and shrinks in proportion to
/// how far its encoding exceeds the limit, so it gets strictly shorter every round and fits within a
/// few rounds. The search still stops after [`MAX_ROUNDS`], so that it ends whatever the codec does.
fn next_chunk<'text>(
    rest: &'text str,
    codec: &dyn StateRecordCodec,
    max_chunk_bytes: usize,
    chunk: &dyn Fn(&str) -> PolicyState,
) -> Result<(PolicyState, String, &'text str), InvalidStateRecord> {
    let mut take = rest.floor_char_boundary(max_chunk_bytes);
    for _round in 0..MAX_ROUNDS {
        let (piece, remainder) = rest
            .split_at_checked(take)
            .ok_or(InvalidStateRecord::EntryTooLarge)?;
        if piece.is_empty() {
            return Err(InvalidStateRecord::EntryTooLarge);
        }
        let state = chunk(piece);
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
    Err(InvalidStateRecord::EntryTooLarge)
}

#[cfg(test)]
mod tests;
