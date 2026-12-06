use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::split;
use crate::port::policy_digest::PolicyDigest;
use crate::port::state_record_codec::StateRecordCodec;
use crate::state::fakes::{HashDigest, TextCodec};
use crate::state::key::ChunkId;
use crate::state::model::PolicyState;
use crate::state::supergraph::SupergraphChunk;

/// Far above the microseconds the split takes, so only a search that never ends reaches it.
const BOUND: Duration = Duration::from_secs(10);

fn chunk(piece: &str) -> PolicyState {
    PolicyState::SupergraphChunk(SupergraphChunk {
        supergraph: ChunkId::new(&"73".repeat(32)).unwrap(),
        text: Arc::from(piece),
    })
}

/// The search returns the first piece that fits: a search that went on shrinking a piece that
/// already fits would never return, so the split runs on its own thread and the test bounds it.
#[test]
fn a_text_that_fits_one_chunk_is_one_chunk_found_without_searching_further() {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let ports: (&dyn StateRecordCodec, &dyn PolicyDigest) = (&TextCodec, &HashDigest);
        let pieces =
            split("schema { query: Query }", ports, 4096, &chunk).map(|pieces| pieces.len());
        sender.send(pieces).unwrap();
    });

    assert_eq!(receiver.recv_timeout(BOUND), Ok(Ok(1)));
}
