use super::*;
use crate::federation::registration::{SubgraphBinding, SubgraphPath};
use crate::state::fakes::{HashDigest, TextCodec};
use crate::value_object::content_hash::ContentHash;
use crate::value_object::identifier::UpstreamId;

const PORTS: (&dyn StateRecordCodec, &dyn PolicyDigest) = (&TextCodec, &HashDigest);

/// Hashes content to 32 copies of its first byte, so a test picks the hash of a text by its start.
#[derive(Debug)]
struct FirstByteHasher;

impl ContentHasher for FirstByteHasher {
    fn hash(&self, content: &[u8]) -> ContentHash {
        ContentHash::new(&[content.first().copied().unwrap_or_default(); 32]).unwrap()
    }
}

/// The hash [`FirstByteHasher`] gives a text that starts with `s` (0x73).
fn hash() -> ChunkId {
    ChunkId::new(&"73".repeat(32)).unwrap()
}

fn layout(text: &str, max: usize) -> SupergraphLayout {
    SupergraphLayout::build_bounded(&hash(), text, PORTS, max).unwrap()
}

fn manifest(layout: &SupergraphLayout) -> &SupergraphManifest {
    let Some((StateKey::SupergraphManifest, PolicyState::SupergraphManifest(manifest))) =
        layout.states().first()
    else {
        panic!("the first state is not the manifest");
    };
    manifest
}

fn chunks(layout: &SupergraphLayout) -> Vec<&SupergraphChunk> {
    layout
        .states()
        .iter()
        .skip(1)
        .map(|(_key, state)| {
            let PolicyState::SupergraphChunk(chunk) = state else {
                panic!("a state after the manifest is not a chunk");
            };
            chunk
        })
        .collect()
}

fn chunk(text: &str) -> SupergraphChunk {
    SupergraphChunk {
        supergraph: hash(),
        text: Arc::from(text),
    }
}

#[test]
fn a_small_supergraph_is_a_manifest_and_one_chunk_addressed_by_its_encoding() {
    let layout = SupergraphLayout::build(&hash(), "schema { query: Query }", PORTS).unwrap();

    let manifest = manifest(&layout);
    let encoded = TextCodec
        .encode(&PolicyState::SupergraphChunk(chunk(
            "schema { query: Query }",
        )))
        .unwrap();
    assert_eq!(manifest.supergraph, hash());
    assert_eq!(manifest.chunks, vec![HashDigest.content_id(&encoded)]);
    assert_eq!(
        layout.states().get(1).map(|(key, _state)| key.clone()),
        Some(StateKey::SupergraphChunk {
            supergraph: hash(),
            chunk: HashDigest.content_id(&encoded),
        })
    );
    assert_eq!(&*chunks(&layout)[0].text, "schema { query: Query }");
}

#[test]
fn a_large_supergraph_is_cut_into_chunks_that_each_fit_and_rejoin_to_the_text() {
    let text = "schema { query: Query } ".repeat(40);

    let layout = layout(&text, 80);

    let chunks = chunks(&layout);
    assert!(chunks.len() > 1);
    assert_eq!(manifest(&layout).chunks.len(), chunks.len());
    for chunk in &chunks {
        let state = PolicyState::SupergraphChunk((*chunk).clone());
        assert!(TextCodec.encode(&state).unwrap().len() <= 80);
    }
    let joined: String = chunks.iter().map(|chunk| &*chunk.text).collect();
    assert_eq!(joined, text);
}

#[test]
fn a_limit_that_holds_no_character_is_refused() {
    assert_eq!(
        SupergraphLayout::build_bounded(&hash(), "schema", PORTS, 0),
        Err(InvalidStateRecord::EntryTooLarge)
    );
}

#[test]
fn a_supergraph_of_one_chunk_shares_the_text_of_the_chunk() {
    let layout = layout("schema { query: Query }", 1_024);
    let chunks = chunks(&layout);

    let supergraph = manifest(&layout)
        .assemble(&chunks, &FirstByteHasher)
        .unwrap();

    assert_eq!(supergraph.hash, hash());
    assert_eq!(&*supergraph.text, "schema { query: Query }");
    assert!(Arc::ptr_eq(&supergraph.text, &chunks[0].text));
}

#[test]
fn a_supergraph_of_several_chunks_is_their_text_in_order() {
    let text = "schema { query: Query } ".repeat(40);
    let layout = layout(&text, 80);

    let supergraph = manifest(&layout)
        .assemble(&chunks(&layout), &FirstByteHasher)
        .unwrap();

    assert_eq!(&*supergraph.text, text);
}

#[test]
fn a_supergraph_that_does_not_hash_to_its_manifest_is_refused() {
    let manifest = SupergraphManifest {
        supergraph: hash(),
        chunks: vec![ChunkId::new("01").unwrap()],
        bindings: SubgraphBindings::default(),
    };

    assert_eq!(
        manifest.assemble(&[&chunk("type Query")], &FirstByteHasher),
        Err(InvalidStateRecord::SupergraphDigest)
    );
}

#[test]
fn chunks_other_than_the_ones_the_manifest_lists_are_refused() {
    let manifest = SupergraphManifest {
        supergraph: hash(),
        chunks: vec![ChunkId::new("01").unwrap(), ChunkId::new("02").unwrap()],
        bindings: SubgraphBindings::default(),
    };

    assert_eq!(
        manifest.assemble(&[&chunk("schema")], &FirstByteHasher),
        Err(InvalidStateRecord::SupergraphDigest)
    );
}

#[test]
fn a_supergraph_above_the_size_limit_is_refused_and_one_at_the_limit_is_kept() {
    let manifest = SupergraphManifest {
        supergraph: hash(),
        chunks: vec![ChunkId::new("01").unwrap(), ChunkId::new("02").unwrap()],
        bindings: SubgraphBindings::default(),
    };
    let half = MAX_SUPERGRAPH_BYTES / 2;
    let (first, at_limit) = (chunk(&"s".repeat(half)), chunk(&"s".repeat(half)));
    let over = chunk(&"s".repeat(half + 1));

    assert!(
        manifest
            .assemble(&[&first, &at_limit], &FirstByteHasher)
            .is_ok()
    );
    assert_eq!(
        manifest.assemble(&[&first, &over], &FirstByteHasher),
        Err(InvalidStateRecord::SupergraphTooLarge)
    );
}

#[test]
fn a_chunk_belongs_to_the_key_of_its_supergraph_only() {
    let state = PolicyState::SupergraphChunk(chunk("schema"));
    let own = StateKey::SupergraphChunk {
        supergraph: hash(),
        chunk: ChunkId::new("01").unwrap(),
    };
    let other = StateKey::SupergraphChunk {
        supergraph: ChunkId::new("0a").unwrap(),
        chunk: ChunkId::new("01").unwrap(),
    };
    let manifest = PolicyState::SupergraphManifest(SupergraphManifest {
        supergraph: hash(),
        chunks: Vec::new(),
        bindings: SubgraphBindings::default(),
    });

    assert!(state.belongs_to(&own));
    assert!(!state.belongs_to(&other));
    assert!(!state.belongs_to(&StateKey::SupergraphManifest));
    assert!(manifest.belongs_to(&StateKey::SupergraphManifest));
    assert!(!manifest.belongs_to(&own));
}

#[test]
fn the_test_codec_names_the_supergraph_and_the_chunks_of_the_manifest() {
    let layout = SupergraphLayout::build(&hash(), "schema { query: Query }", PORTS).unwrap();
    let manifest = manifest(&layout).clone();

    let encoded = TextCodec
        .encode(&PolicyState::SupergraphManifest(manifest.clone()))
        .unwrap();

    assert_eq!(
        encoded,
        format!(
            "supergraph manifest {} {:?}",
            manifest.supergraph, manifest.chunks
        )
    );
}

#[test]
fn a_layout_with_bindings_carries_them_in_its_manifest_and_keeps_its_chunks() {
    let bare = layout("schema { query: Query }", 80);
    let binding = SubgraphBinding {
        upstream_id: UpstreamId::parse("0193a5a0-0000-7000-8000-000000000001").unwrap(),
        path: SubgraphPath::default_path(),
    };
    let bindings = SubgraphBindings::decoded([("STUB".to_owned(), binding)]).unwrap();

    let bound = bare.clone().with_bindings(bindings.clone());

    assert!(manifest(&bare).bindings.is_empty());
    assert_eq!(manifest(&bound).bindings, bindings);
    assert_eq!(manifest(&bound).chunks, manifest(&bare).chunks);
    assert_eq!(chunks(&bound), chunks(&bare));
}

#[test]
fn a_layout_without_a_manifest_has_nowhere_to_carry_bindings() {
    let empty = SupergraphLayout { states: Vec::new() };

    let bound = empty.clone().with_bindings(SubgraphBindings::default());

    assert_eq!(bound, empty);
}
