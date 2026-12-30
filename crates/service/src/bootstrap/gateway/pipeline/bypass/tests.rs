use std::sync::Arc;

use iam_application::{BypassTarget, BypassVariables};
use iam_domain::{
    ForwardError, HttpMethod, PendingValidation, PolicyVersion, RouteFlag, RouteFlags, RouteState,
    ServiceName, SubgraphBinding, SubgraphPath, UpstreamId, UpstreamState,
};
use test_support::gateway_snapshot::GatewaySnapshot;
use test_support::log::LogRecorder;
use test_support::route::{route, route_draft};
use test_support::seed::TestRng;
use test_support::upstream::upstream_forwarding;
use tracing::subscriber::with_default;
use tracing_subscriber::Registry;
use tracing_subscriber::layer::SubscriberExt as _;

use axum::body::Body;
use axum::http::Uri;
use axum::response::Response;

use super::{
    FEDERATED_REQUESTS_METRIC, Fallbacks, Masking, Routed, Unfollowable, answered, bypassed, count,
    variables_fit,
};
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
    let subgraph = UpstreamState::of(upstream_forwarding(&mut rng, "stub", "stub", true).parts());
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
        variables: BypassVariables::default(),
    }
}

impl World {
    fn routed(&self) -> Routed<'_> {
        Routed {
            snapshot: &self.snapshot,
            route: &self.route,
            router: &self.router,
        }
    }
}

#[test]
fn a_bound_upstream_of_the_snapshot_receives_the_request_at_the_path_of_its_binding() {
    let world = world();

    let resolved = bypassed(
        &world.routed(),
        Some(target_on(world.subgraph.id, "/subgraph/graphql")),
        &Fallbacks::default(),
    )
    .unwrap();

    let target = resolved.target;
    assert_eq!(resolved.uri.path(), "/subgraph/graphql");
    assert_eq!(resolved.uri.query(), None);
    assert_eq!(resolved.subgraph.as_str(), "stub");
    assert_eq!(target.upstream(), &world.subgraph.name);
    assert_eq!(target.route(), world.route.id);
    assert_eq!(
        target.service().service,
        world.subgraph.settings.service_name()
    );
    assert!(target.forward_credentials());
    assert!(target.bypasses_router());
    assert!(target.federated());
    assert_eq!(target.body_limit(), world.route.fields.body_limit().bytes());
}

#[test]
fn credentials_go_to_the_subgraph_only_when_the_upstream_of_the_route_forwards_them_too() {
    let world = world();
    let mut rng = TestRng::from_env();
    let closed =
        UpstreamState::of(upstream_forwarding(&mut rng, "router", "federation", false).parts());
    let routed = Routed {
        router: &closed,
        ..world.routed()
    };

    let resolved = bypassed(
        &routed,
        Some(target_on(world.subgraph.id, "/graphql")),
        &Fallbacks::default(),
    )
    .unwrap();

    assert!(!resolved.target.forward_credentials());
}

#[test]
fn no_bypass_target_or_an_upstream_the_snapshot_lacks_leaves_the_request_to_the_router() {
    let world = world();
    let unknown = UpstreamId::parse("00000000-0000-0000-0000-0000000000ff").unwrap();
    let fallbacks = Fallbacks::default();
    let (recorder, guard) = LogRecorder::install();

    let without = bypassed(&world.routed(), None, &fallbacks);
    let silent = recorder.lines().len();
    let unbound = bypassed(
        &world.routed(),
        Some(target_on(unknown, "/graphql")),
        &fallbacks,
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
    assert_eq!(warning.field("upstream_path"), Some("/graphql"));
    assert_eq!(warning.field("reason"), Some("unknown_upstream"));
}

#[test]
fn a_bound_upstream_of_another_catalogue_service_leaves_the_request_to_the_router() {
    let world = world();
    let mut target = target_on(world.subgraph.id, "/graphql");
    target.owner = ServiceName::new("billing").unwrap();
    let (recorder, guard) = LogRecorder::install();

    let resolved = bypassed(&world.routed(), Some(target), &Fallbacks::default());
    drop(guard);

    assert!(resolved.is_none());
    assert_eq!(recorder.lines()[0].field("reason"), Some("other_service"));
}

#[test]
fn a_broken_binding_is_logged_once_per_subgraph_and_policy_version() {
    let world = world();
    let unknown = UpstreamId::parse("00000000-0000-0000-0000-0000000000ff").unwrap();
    let newer = GatewaySnapshot::at(PolicyVersion::new(4).unwrap());
    let older = GatewaySnapshot::at(PolicyVersion::new(2).unwrap());
    let fallbacks = Fallbacks::default();
    let broken = |owner: &str| {
        let mut target = target_on(unknown, "/graphql");
        target.owner = ServiceName::new(owner).unwrap();
        Some(target)
    };
    let (recorder, guard) = LogRecorder::install();

    for _ in 0..3 {
        assert!(bypassed(&world.routed(), broken("stub"), &fallbacks).is_none());
    }
    assert!(bypassed(&world.routed(), broken("billing"), &fallbacks).is_none());
    let on_newer = Routed {
        snapshot: &newer,
        ..world.routed()
    };
    assert!(bypassed(&on_newer, broken("stub"), &fallbacks).is_none());
    let on_older = Routed {
        snapshot: &older,
        ..world.routed()
    };
    assert!(bypassed(&on_older, broken("stub"), &fallbacks).is_none());
    assert!(bypassed(&on_newer, broken("stub"), &fallbacks).is_none());
    drop(guard);

    let subgraphs: Vec<Option<String>> = recorder
        .lines()
        .iter()
        .map(|line| line.field("subgraph").map(str::to_owned))
        .collect();
    assert_eq!(
        subgraphs,
        [
            Some("stub".to_owned()),
            Some("billing".to_owned()),
            Some("stub".to_owned())
        ]
    );
}

#[test]
fn every_path_a_registration_accepts_is_a_request_target_and_only_non_ascii_targets_are_refused() {
    for byte in 0_u8..=255 {
        let character = char::from(byte);
        let path = format!("/a{character}b");
        let registered = SubgraphPath::new(&path).is_ok();
        let target = path.parse::<Uri>().is_ok_and(|uri| uri.path() == path);

        if byte.is_ascii() {
            assert_eq!(registered, target, "byte {byte:#04x}");
        } else {
            assert!(!registered, "byte {byte:#04x} must be percent-encoded");
        }
    }
}

#[tokio::test]
async fn only_the_answer_of_a_bypassed_subgraph_is_restricted_and_masked() {
    let answer = || {
        let mut response = Response::new(Body::from(r#"{"errors":[{"message":"secret"}]}"#));
        let headers = response.headers_mut();
        headers.insert("set-cookie", "a=b".parse().unwrap());
        headers.insert("content-type", "application/json".parse().unwrap());
        response
    };
    let masking = || Some(Masking::new(ServiceName::new("stub").unwrap()));

    let relayed = answered(None, Ok(answer())).await.unwrap();
    let masked = answered(masking(), Ok(answer())).await.unwrap();
    let failed = answered(masking(), Err(ForwardError::NoEndpoint)).await;

    assert!(relayed.headers().contains_key("set-cookie"));
    assert!(!masked.headers().contains_key("set-cookie"));
    let body = axum::body::to_bytes(masked.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("secret"));
    assert_eq!(failed.err(), Some(ForwardError::NoEndpoint));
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

/// The upstream of the targets whose variables are checked; the check never reads it.
const VARIABLES_UPSTREAM: &str = "00000000-0000-0000-0000-0000000000a7";

/// A target whose operation declares no variable.
fn target_without_variables() -> BypassTarget {
    target_on(UpstreamId::parse(VARIABLES_UPSTREAM).unwrap(), "/graphql")
}

/// A target whose operation declares `$n: Int` and `$a: ID!`.
fn target_declaring_variables() -> BypassTarget {
    let mut declared = PendingValidation::default();
    declared.add_variable("n", "Int");
    declared.add_variable("a", "ID!");
    BypassTarget {
        variables: BypassVariables::of(&declared).unwrap(),
        ..target_without_variables()
    }
}

#[test]
fn variables_that_the_router_would_coerce_keep_the_bypass() {
    let target = target_declaring_variables();
    let fits = |variables: serde_json::Value| variables_fit(&target, Some(&variables));

    assert!(fits(serde_json::json!({ "n": 2, "a": "x" })));
    assert!(fits(serde_json::json!({ "n": null, "a": 7 })));
    assert!(fits(serde_json::json!({ "a": "x" })));
    assert!(variables_fit(&target_without_variables(), None));
    assert!(variables_fit(
        &target_without_variables(),
        Some(&serde_json::json!({}))
    ));
}

#[test]
fn variables_that_the_router_might_refuse_keep_the_router() {
    let target = target_declaring_variables();
    let fits = |variables: serde_json::Value| variables_fit(&target, Some(&variables));

    assert!(!variables_fit(&target, None));
    assert!(!fits(serde_json::Value::Null));
    assert!(!fits(serde_json::json!([])));
    assert!(!fits(serde_json::json!({ "n": "abc", "a": "x" })));
    assert!(!fits(serde_json::json!({ "n": 1.5, "a": "x" })));
    assert!(!fits(
        serde_json::json!({ "n": 3_000_000_000_i64, "a": "x" })
    ));
    assert!(!fits(
        serde_json::json!({ "n": 18_446_744_073_709_551_615_u64, "a": "x" })
    ));
    assert!(!fits(serde_json::json!({ "n": [1], "a": "x" })));
    assert!(!fits(serde_json::json!({ "n": { "v": 1 }, "a": "x" })));
    assert!(!fits(serde_json::json!({ "a": true })));
    assert!(!fits(serde_json::json!({ "a": null })));
    assert!(!fits(serde_json::json!({ "a": "x", "m": 1 })));
}

#[test]
fn a_fallback_to_the_router_is_logged_with_the_binding_and_the_reason() {
    let (recorder, _guard) = LogRecorder::install();

    let id = "00000000-0000-0000-0000-0000000000ff";
    let target = target_on(UpstreamId::parse(id).unwrap(), "/graphql");
    super::fell_back(&target, Unfollowable::UnknownUpstream);

    let lines: Vec<_> = recorder
        .lines()
        .into_iter()
        .map(|line| (line.level, line.message, line.fields))
        .collect();
    let expected = [(
        tracing::Level::WARN,
        "the binding of a bypassed subgraph cannot be followed: the operation goes to the router"
            .to_owned(),
        vec![
            ("subgraph".to_owned(), "stub".to_owned()),
            ("upstream_id".to_owned(), id.to_owned()),
            ("upstream_path".to_owned(), "/graphql".to_owned()),
            ("reason".to_owned(), "unknown_upstream".to_owned()),
        ],
    )];
    assert_eq!(lines, expected);
}

#[test]
fn every_reason_against_a_binding_has_its_word() {
    let words = [
        Unfollowable::UnknownUpstream,
        Unfollowable::OtherService,
        Unfollowable::InvalidPath,
    ]
    .map(Unfollowable::as_str);

    assert_eq!(words, ["unknown_upstream", "other_service", "invalid_path"]);
}
