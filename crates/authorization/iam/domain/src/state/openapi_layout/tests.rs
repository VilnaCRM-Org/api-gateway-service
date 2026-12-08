use super::*;
use crate::state::fakes::{HashDigest, TextCodec};

const PORTS: (&dyn StateRecordCodec, &dyn PolicyDigest) = (&TextCodec, &HashDigest);

fn service() -> ServiceName {
    ServiceName::new("core").unwrap()
}

fn document() -> ChunkId {
    ChunkId::new("0a0b0c").unwrap()
}

fn layout(text: &str, max: usize) -> Result<OpenApiDocumentLayout, InvalidStateRecord> {
    let (service, document) = (service(), document());
    OpenApiDocumentLayout::build_bounded(
        OpenApiDocumentSource {
            service: &service,
            document: &document,
            text,
        },
        PORTS,
        max,
    )
}

/// The encoded size of a chunk of `text` with the test codec.
fn encoded(text: &str) -> usize {
    TextCodec
        .encode(&PolicyState::OpenApiChunk(OpenApiDocumentChunk {
            service: service(),
            document: document(),
            text: text.to_owned(),
        }))
        .unwrap()
        .len()
}

fn manifest(layout: &OpenApiDocumentLayout) -> &OpenApiDocumentManifest {
    let Some((StateKey::OpenApiManifest(_), PolicyState::OpenApiManifest(manifest))) =
        layout.states().first()
    else {
        panic!("the first state is not the manifest");
    };
    manifest
}

fn pieces(layout: &OpenApiDocumentLayout) -> Vec<String> {
    layout
        .states()
        .iter()
        .skip(1)
        .map(|(_key, state)| {
            let PolicyState::OpenApiChunk(chunk) = state else {
                panic!("a state after the manifest is not a chunk");
            };
            chunk.text.clone()
        })
        .collect()
}

#[test]
fn a_small_document_is_one_chunk_and_a_manifest_that_names_it() {
    let (service, document) = (service(), document());
    let text = r#"{"openapi":"3.1.0"}"#;

    let built = OpenApiDocumentLayout::build(
        OpenApiDocumentSource {
            service: &service,
            document: &document,
            text,
        },
        PORTS,
    )
    .unwrap();

    let chunk_id = HashDigest.content_id(&TextCodec.encode(&built.states()[1].1).unwrap());
    assert_eq!(built.states().len(), 2);
    assert_eq!(
        manifest(&built),
        &OpenApiDocumentManifest {
            service: service.clone(),
            document: document.clone(),
            chunks: vec![chunk_id.clone()],
        }
    );
    assert_eq!(
        built.states()[1].0,
        StateKey::OpenApiChunk {
            service,
            document,
            chunk: chunk_id,
        }
    );
    assert_eq!(pieces(&built), [text]);
}

#[test]
fn a_large_document_is_cut_into_chunks_that_each_fit_and_rejoin_to_the_text() {
    let text = "abcdefghij".repeat(10);
    let max = encoded("") + 30;

    let built = layout(&text, max).unwrap();

    let chunks = pieces(&built);
    assert_eq!(chunks.len(), 4);
    assert_eq!(chunks.concat(), text);
    assert!(chunks.iter().all(|piece| encoded(piece) <= max));
    assert_eq!(chunks[0].len(), 30);
    assert_eq!(manifest(&built).chunks.len(), 4);
}

#[test]
fn a_chunk_that_fills_the_limit_exactly_is_kept_whole() {
    let text = "abcdefghij";
    let max = encoded(text);

    let built = layout(text, max).unwrap();

    assert_eq!(pieces(&built), [text]);
}

#[test]
fn a_chunk_whose_encoding_grows_is_shrunk_until_it_fits() {
    let text = "\"".repeat(40);
    let max = encoded("") + 30;

    let built = layout(&text, max).unwrap();

    let chunks = pieces(&built);
    assert_eq!(chunks.concat(), text);
    assert!(chunks.iter().all(|piece| encoded(piece) <= max));
    assert_eq!(chunks[0].len(), 15);
}

#[test]
fn a_chunk_never_splits_a_character() {
    let text = "é€".repeat(20);
    let max = encoded("") + 7;

    let built = layout(&text, max).unwrap();

    let chunks = pieces(&built);
    assert_eq!(chunks.concat(), text);
    assert!(chunks.iter().all(|piece| encoded(piece) <= max));
    assert_eq!(chunks[0], "é€é");
}

#[test]
fn a_limit_that_holds_no_character_is_refused() {
    assert_eq!(
        layout("abc", encoded("")),
        Err(InvalidStateRecord::EntryTooLarge)
    );
    assert_eq!(layout("abc", 0), Err(InvalidStateRecord::EntryTooLarge));
}

#[test]
fn an_empty_document_is_a_manifest_without_chunks() {
    let built = layout("", 64).unwrap();

    assert_eq!(built.states().len(), 1);
    assert_eq!(manifest(&built).chunks.len(), 0);
}

#[test]
fn the_same_document_always_has_the_same_layout() {
    let text = "abcdefghij".repeat(10);
    let max = encoded("") + 30;

    assert_eq!(layout(&text, max), layout(&text, max));
    assert_ne!(
        manifest(&layout(&text, max).unwrap()).chunks,
        manifest(&layout(&"x".repeat(100), max).unwrap()).chunks
    );
}
