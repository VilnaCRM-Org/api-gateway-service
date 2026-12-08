//! The route-table version of a snapshot (ADR 0033): it moves to the version of every applied
//! version that writes or deletes a route, and nowhere else.

use iam_domain::{LogEpoch, PolicyVersion};

use super::history::raw_entries;
use super::support::{Rig, role, route, route_key, version};

#[test]
fn a_snapshot_without_a_route_has_route_table_version_zero() {
    let mut rig = Rig::new();
    rig.apply(vec![role(1, &["rest:cat-0:*"])]);
    rig.builder.flush();

    assert_eq!(rig.snapshot().route_table_version(), PolicyVersion::ZERO);
}

#[test]
fn a_version_that_writes_a_route_moves_the_route_table_version() {
    let mut rig = Rig::new();
    rig.apply(vec![role(1, &["rest:cat-0:*"])]);
    rig.apply(vec![route(1, "api.example.com")]);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert_eq!(snapshot.version(), version(2));
    assert_eq!(snapshot.route_table_version(), version(2));
}

#[test]
fn a_version_that_touches_no_route_keeps_the_route_table_version() {
    let mut rig = Rig::new();
    rig.apply(vec![route(1, "api.example.com")]);
    rig.apply(vec![role(1, &["rest:cat-0:*"])]);
    rig.builder.flush();

    let snapshot = rig.snapshot();
    assert_eq!(snapshot.version(), version(2));
    assert_eq!(snapshot.route_table_version(), version(1));
}

#[test]
fn a_version_that_deletes_a_route_moves_the_route_table_version() {
    let mut rig = Rig::new();
    rig.apply(vec![
        route(1, "api.example.com"),
        route(2, "api.example.com"),
    ]);
    rig.apply(vec![(route_key(1), None)]);
    rig.builder.flush();

    assert_eq!(rig.snapshot().route_table_version(), version(2));
}

#[test]
fn a_rebuild_with_routes_takes_the_rebuilt_version() {
    let mut source = Rig::new();
    source.apply(vec![route(1, "api.example.com")]);
    source.apply(vec![role(1, &["rest:cat-0:*"])]);
    source.builder.flush();
    let mut rig = Rig::new();
    rig.builder
        .rebuild(
            &raw_entries(&source),
            version(source.version),
            LogEpoch::new(1).unwrap(),
        )
        .unwrap();

    assert_eq!(rig.snapshot().route_table_version(), version(2));
}
