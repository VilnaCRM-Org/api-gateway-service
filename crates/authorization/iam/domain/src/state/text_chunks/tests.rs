use std::sync::Arc;

use super::split;
use crate::error::InvalidStateRecord;
use crate::port::policy_digest::PolicyDigest;
use crate::port::state_record_codec::StateRecordCodec;
use crate::state::fakes::{HashDigest, TextCodec};
use crate::state::key::ChunkId;
use crate::state::model::PolicyState;
use crate::state::supergraph::SupergraphChunk;

const PORTS: (&dyn StateRecordCodec, &dyn PolicyDigest) = (&TextCodec, &HashDigest);
const MAX: usize = 4096;

fn chunk_of(text: &str) -> PolicyState {
    PolicyState::SupergraphChunk(SupergraphChunk {
        supergraph: ChunkId::new(&"73".repeat(32)).unwrap(),
        text: Arc::from(text),
    })
}

#[test]
fn a_text_that_fits_one_chunk_is_one_chunk() {
    let pieces = split("schema { query: Query }", PORTS, MAX, &chunk_of).unwrap();

    assert_eq!(pieces.len(), 1);
}

/// A chunk whose encoding never fits, whatever piece it holds, is refused once the search has used
/// its rounds, and the search does not go on until the piece is empty.
#[test]
fn a_chunk_that_never_fits_is_refused_after_the_rounds_of_the_search() {
    let oversized = "x".repeat(MAX);
    let never_fits = |_piece: &str| chunk_of(&oversized);

    let result = split(&"a".repeat(MAX), PORTS, MAX, &never_fits);

    assert_eq!(
        result.map(|pieces| pieces.len()),
        Err(InvalidStateRecord::EntryTooLarge)
    );
}
