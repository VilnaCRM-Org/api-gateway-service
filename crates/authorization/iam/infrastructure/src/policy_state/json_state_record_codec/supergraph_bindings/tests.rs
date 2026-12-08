use iam_domain::{
    ChunkId, InvalidStateRecord, PolicyState, StateKey, StateRecordCodec as _, SubgraphBinding,
    SubgraphBindings, SubgraphPath, SupergraphManifest, UpstreamId,
};
use rstest::rstest;

use super::super::JsonStateRecordCodec;

const STUB_UPSTREAM: &str = "5b2e9c1a-7d3f-4a6b-8c0d-1e2f3a4b5c6d";
const IAM_UPSTREAM: &str = "6c3f0d2b-8e4a-4b7c-9d1e-2f3a4b5c6d7e";

fn binding(upstream: &str, path: &str) -> SubgraphBinding {
    SubgraphBinding {
        upstream_id: UpstreamId::parse(upstream).unwrap(),
        path: SubgraphPath::new(path).unwrap(),
    }
}

fn bound_manifest() -> PolicyState {
    PolicyState::SupergraphManifest(SupergraphManifest {
        supergraph: ChunkId::new("0c0d").unwrap(),
        chunks: vec![ChunkId::new("00ff").unwrap()],
        bindings: SubgraphBindings::decoded([
            ("STUB".to_owned(), binding(STUB_UPSTREAM, "/graphql")),
            ("IAM".to_owned(), binding(IAM_UPSTREAM, "/internal/graphql")),
        ])
        .unwrap(),
    })
}

fn decode(payload: &str) -> Result<PolicyState, InvalidStateRecord> {
    JsonStateRecordCodec.decode(&StateKey::SupergraphManifest, payload)
}

#[test]
fn a_manifest_with_bindings_encodes_them_by_graph_in_canonical_order() {
    let encoded = JsonStateRecordCodec.encode(&bound_manifest()).unwrap();

    assert_eq!(
        encoded,
        concat!(
            r#"{"bindings":{"IAM":{"path":"/internal/graphql","upstreamId":"6c3f0d2b-8e4a-4b7c-9d1e-2f3a4b5c6d7e"},"#,
            r#""STUB":{"path":"/graphql","upstreamId":"5b2e9c1a-7d3f-4a6b-8c0d-1e2f3a4b5c6d"}},"#,
            r#""chunks":["00ff"],"schemaVersion":1,"supergraph":"0c0d"}"#
        )
    );
}

#[test]
fn a_manifest_with_bindings_decodes_to_the_same_state() {
    let encoded = JsonStateRecordCodec.encode(&bound_manifest()).unwrap();

    let decoded = decode(&encoded).unwrap();

    assert_eq!(decoded, bound_manifest());
    let PolicyState::SupergraphManifest(manifest) = decoded else {
        panic!("not a manifest");
    };
    assert_eq!(
        manifest.bindings.get("STUB"),
        Some(&binding(STUB_UPSTREAM, "/graphql"))
    );
    assert_eq!(manifest.bindings.get("BILLING"), None);
}

#[test]
fn a_manifest_written_before_the_bindings_decodes_with_every_graph_unbound() {
    let decoded = decode(r#"{"chunks":["00ff"],"schemaVersion":1,"supergraph":"0c0d"}"#).unwrap();

    let PolicyState::SupergraphManifest(manifest) = decoded else {
        panic!("not a manifest");
    };
    assert!(manifest.bindings.is_empty());
    assert_eq!(manifest.bindings.get("STUB"), None);
}

#[test]
fn a_manifest_without_bindings_encodes_as_before_the_bindings_existed() {
    let unbound = PolicyState::SupergraphManifest(SupergraphManifest {
        supergraph: ChunkId::new("0c0d").unwrap(),
        chunks: vec![ChunkId::new("00ff").unwrap()],
        bindings: SubgraphBindings::default(),
    });

    assert_eq!(
        JsonStateRecordCodec.encode(&unbound).unwrap(),
        r#"{"chunks":["00ff"],"schemaVersion":1,"supergraph":"0c0d"}"#
    );
}

#[rstest]
#[case::not_an_object(r#""bindings":[]"#, "bindings")]
#[case::entry_not_an_object(r#""bindings":{"STUB":1}"#, "bindings")]
#[case::bad_graph(r#""bindings":{"stub":{"path":"/graphql","upstreamId":"5b2e9c1a-7d3f-4a6b-8c0d-1e2f3a4b5c6d"}}"#, "bindings")]
#[case::missing_path(
    r#""bindings":{"STUB":{"upstreamId":"5b2e9c1a-7d3f-4a6b-8c0d-1e2f3a4b5c6d"}}"#,
    "path"
)]
#[case::relative_path(
    r#""bindings":{"STUB":{"path":"graphql","upstreamId":"5b2e9c1a-7d3f-4a6b-8c0d-1e2f3a4b5c6d"}}"#,
    "path"
)]
#[case::bad_upstream(
    r#""bindings":{"STUB":{"path":"/graphql","upstreamId":"x"}}"#,
    "upstreamId"
)]
#[case::missing_upstream(r#""bindings":{"STUB":{"path":"/graphql"}}"#, "upstreamId")]
fn a_binding_that_breaks_an_invariant_refuses_the_manifest(
    #[case] bindings: &str,
    #[case] field: &'static str,
) {
    let payload =
        format!(r#"{{{bindings},"chunks":["00ff"],"schemaVersion":1,"supergraph":"0c0d"}}"#);

    assert_eq!(decode(&payload), Err(InvalidStateRecord::Field { field }));
}
