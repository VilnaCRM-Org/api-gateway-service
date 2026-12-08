//! The bindings of the graphs of the active supergraph (Story 8.4): decoded from the manifest into
//! the snapshot, resolved by graph without a database read, replaced with the manifest, dropped
//! with the supergraph, and covered by the derived-state check.

use std::sync::Arc;

use iam_domain::{
    CHECK_GROUPS, ChunkId, ContentHasher as _, DerivedStateAudit as _, StateKey, SubgraphBinding,
    SubgraphBindings, SubgraphPath, SupergraphLayout,
};

use super::support::{Edit, Rig, upstream_id};
use crate::content_hasher::Sha256ContentHasher;
use crate::policy_snapshot::fnv::SHARD_COUNT;
use crate::policy_state::json_state_record_codec::JsonStateRecordCodec;
use crate::policy_state::sha256_policy_digest::Sha256PolicyDigest;

const SDL: &str = "enum join__Graph {\n  IAM @join__graph(name: \"iam\", url: \"http://app:8080/graphql\")\n  STUB @join__graph(name: \"stub\", url: \"http://federation-stub:8080/graphql\")\n}";

fn binding(upstream: u32, path: &str) -> SubgraphBinding {
    SubgraphBinding {
        upstream_id: upstream_id(upstream),
        path: SubgraphPath::new(path).unwrap(),
    }
}

fn bindings(entries: &[(&str, SubgraphBinding)]) -> SubgraphBindings {
    SubgraphBindings::decoded(
        entries
            .iter()
            .map(|(graph, binding)| ((*graph).to_owned(), binding.clone())),
    )
    .unwrap()
}

/// The manifest and the chunks of [`SDL`] carrying `bindings`.
fn layout(bindings: SubgraphBindings) -> Vec<Edit> {
    let hash = ChunkId::new(&Sha256ContentHasher.hash(SDL.as_bytes()).to_string()).unwrap();
    SupergraphLayout::build(&hash, SDL, (&JsonStateRecordCodec, &Sha256PolicyDigest))
        .unwrap()
        .with_bindings(bindings)
        .states()
        .iter()
        .map(|(key, state)| (key.clone(), Some(state.clone())))
        .collect()
}

fn audit_all(rig: &mut Rig) -> Result<usize, iam_domain::DerivedMismatch> {
    (0..CHECK_GROUPS).try_fold(0_usize, |total, group| {
        rig.builder
            .audit_group(group)
            .map(|checked| total.saturating_add(checked))
    })
}

#[test]
fn the_snapshot_resolves_a_bound_graph_to_its_upstream_and_path_and_an_unbound_one_to_none() {
    let mut rig = Rig::new();
    rig.apply(layout(bindings(&[("STUB", binding(1, "/graphql"))])));
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert_eq!(
        snapshot.subgraph_binding("STUB"),
        Some(&binding(1, "/graphql"))
    );
    assert_eq!(snapshot.subgraph_binding("IAM"), None);
    assert_eq!(snapshot.subgraph_binding("BILLING"), None);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn a_manifest_without_bindings_leaves_every_graph_unbound() {
    let mut rig = Rig::new();
    rig.apply(layout(SubgraphBindings::default()));
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert!(snapshot.supergraph().is_some());
    assert_eq!(snapshot.subgraph_binding("STUB"), None);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn a_new_manifest_replaces_the_bindings_and_moves_the_derived_hash() {
    let mut rig = Rig::new();
    rig.apply(layout(bindings(&[("STUB", binding(1, "/graphql"))])));
    let before = rig.builder.working.derived_hash;
    let rebound = layout(bindings(&[
        ("IAM", binding(2, "/internal/graphql")),
        ("STUB", binding(3, "/api/graphql")),
    ]));
    let manifest = rebound.into_iter().take(1).collect();

    rig.apply(manifest);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert_eq!(
        snapshot.subgraph_binding("STUB"),
        Some(&binding(3, "/api/graphql"))
    );
    assert_eq!(
        snapshot.subgraph_binding("IAM"),
        Some(&binding(2, "/internal/graphql"))
    );
    assert_ne!(rig.builder.working.derived_hash, before);
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn removing_the_supergraph_drops_its_bindings() {
    let mut rig = Rig::new();
    let edits = layout(bindings(&[("STUB", binding(1, "/graphql"))]));
    let removal = edits
        .iter()
        .map(|(key, _state)| (key.clone(), None))
        .collect();
    rig.apply(edits);

    rig.apply(removal);
    rig.builder.flush();

    assert_eq!(rig.snapshot().subgraph_binding("STUB"), None);
    assert!(rig.builder.working.supergraph_bindings.is_empty());
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));
}

#[test]
fn the_derived_state_check_finds_bindings_that_are_not_the_ones_of_the_manifest() {
    let mut rig = Rig::new();
    rig.apply(layout(bindings(&[("STUB", binding(1, "/graphql"))])));
    assert_eq!(audit_all(&mut rig), Ok(SHARD_COUNT));

    rig.builder.working.supergraph_bindings =
        Arc::new(bindings(&[("STUB", binding(2, "/graphql"))]));

    assert!(audit_all(&mut rig).is_err());
}

#[test]
fn the_derived_state_check_finds_bindings_missing_from_the_snapshot() {
    let mut rig = Rig::new();
    rig.apply(layout(bindings(&[("STUB", binding(1, "/graphql"))])));

    rig.builder.working.supergraph_bindings = Arc::default();

    assert!(audit_all(&mut rig).is_err());
    assert!(
        rig.builder
            .working
            .shards
            .get(&StateKey::SupergraphManifest)
            .is_some()
    );
}
