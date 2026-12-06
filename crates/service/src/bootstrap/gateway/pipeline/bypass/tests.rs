use std::sync::Arc;

use iam_application::BypassTarget;
use iam_domain::{
    HttpMethod, PolicyVersion, RouteFlag, RouteFlags, RouteState, ServiceName, SubgraphBinding,
    SubgraphPath, UpstreamId, UpstreamState,
};
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::log::LogRecorder;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;
use tracing::subscriber::with_default;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

use super::{FEDERATED_REQUESTS_METRIC, bypassed, count};
use crate::bootstrap::gateway::metrics::{Metrics, Plane};
use crate::bootstrap::gateway::pipeline::target_of;

/// The federated route on the router upstream, a route that is not federated, and both upstreams
/// in one snapshot.
struct World {
    route: RouteState,
    plain: RouteState,
    router: UpstreamState,
    subgraph: UpstreamState,
    snapshot: GatewaySnapshot,
}

fn world() -> World {
    let mut rng = TestRng::from_env();
    let router =
        UpstreamState::of(upstream_forwarding(&mut rng, "router", "federation", true).parts());
    let subgraph = UpstreamState::of(upstream_forwarding(&mut rng, "stub", "stub", false).parts());
    let mut draft = route_draft(
        "api.example.test",
        "/graphql",
        &[HttpMethod::Post],
        "federation",
        router.id,
    );
    draft.flags = RouteFlags::default()
        .with(RouteFlag::Graphql, true)
        .with(RouteFlag::Federated, true);
    let federated = RouteState::of(route(&mut rng, &draft).parts());
    let plain_draft = route_draft(
        "api.example.test",
        "/api/users",
        &[HttpMethod::Get],
        "stub",
        subgraph.id,
    );
    let plain = RouteState::of(route(&mut rng, &plain_draft).parts());
    let snapshot = GatewaySnapshot::at(PolicyVersion::new(3).unwrap())
        .with_upstream(router.clone())
        .with_upstream(subgraph.clone());
    World {
        route: federated,
        plain,
        router,
        subgraph,
        snapshot,
    }
}

fn target_on(upstream_id: UpstreamId, path: &str) -> BypassTarget {
    BypassTarget {
        owner: ServiceName::new("stub").unwrap(),
        binding: SubgraphBinding {
            upstream_id,
            path: SubgraphPath::new(path).unwrap(),
        },
    }
}

#[test]
fn a_bound_upstream_of_the_snapshot_receives_the_request_at_the_path_of_its_binding() {
    let world = world();

    let (target, uri) = bypassed(
        &world.snapshot,
        &world.route,
        Some(target_on(world.subgraph.id, "/subgraph/graphql")),
    )
    .unwrap();

    assert_eq!(uri.path(), "/subgraph/graphql");
    assert_eq!(uri.query(), None);
    assert_eq!(target.upstream(), &world.subgraph.name);
    assert_eq!(target.route(), world.route.id);
    assert_eq!(
        target.service().service,
        world.subgraph.settings.service_name()
    );
    assert!(!target.forward_credentials());
    assert!(target.bypasses_router());
    assert!(target.federated());
    assert_eq!(target.body_limit(), world.route.fields.body_limit().bytes());
}

#[test]
fn no_bypass_target_or_an_upstream_the_snapshot_lacks_leaves_the_request_to_the_router() {
    let world = world();
    let unknown = UpstreamId::parse("00000000-0000-0000-0000-0000000000ff").unwrap();
    let (recorder, guard) = LogRecorder::install();

    let without = bypassed(&world.snapshot, &world.route, None);
    let silent = recorder.lines().len();
    let unbound = bypassed(
        &world.snapshot,
        &world.route,
        Some(target_on(unknown, "/graphql")),
    );
    drop(guard);

    assert!(without.is_none());
    assert!(unbound.is_none());
    assert_eq!(silent, 0);
    let lines = recorder.lines();
    assert_eq!(lines.len(), 1);
    let warning = &lines[0];
    assert_eq!(warning.level, tracing::Level::WARN);
    assert!(warning.message.contains("the operation goes to the router"));
    assert_eq!(warning.field("subgraph"), Some("stub"));
    assert_eq!(
        warning.field("upstream_id"),
        Some("00000000-0000-0000-0000-0000000000ff")
    );
    assert_eq!(warning.field("path"), Some("/graphql"));
}

/// The value of the series `series` in the Prometheus text `text`; 0 when it has none.
fn value_of(text: &str, series: &str) -> u64 {
    text.lines()
        .find_map(|line| line.strip_prefix(series)?.strip_prefix(' '))
        .map_or(0, |value| value.parse().unwrap())
}

#[test]
fn every_forwarded_federated_request_counts_by_its_path_and_no_other_request_counts() {
    let world = world();
    let routed = target_of(&world.router, &world.route);
    let bypassing = target_of(&world.subgraph, &world.route).bypassing_router();
    let plain = target_of(&world.subgraph, &world.plain);
    let metrics = Arc::new(Metrics::new());

    with_default(Registry::default().with(metrics.layer()), || {
        count(&routed);
        count(&routed);
        count(&bypassing);
        count(&plain);
    });

    let text = metrics.render(Plane::Gateway);
    let series = |path: &str| format!("{FEDERATED_REQUESTS_METRIC}{{path=\"{path}\"}}");
    assert_eq!(value_of(&text, &series("router")), 2);
    assert_eq!(value_of(&text, &series("bypass")), 1);
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with(FEDERATED_REQUESTS_METRIC))
            .count(),
        2
    );
}
