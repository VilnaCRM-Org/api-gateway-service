use std::time::Duration;

use rstest::rstest;

use super::{
    DEFAULT_GATEWAY_FLEET_LABEL, DEFAULT_GATEWAY_NAMESPACE, DEFAULT_SYNC_FENCE_MARGIN,
    PodDiscovery, sync_fence_settings,
};
use crate::cli::{ServeArgs, SyncFenceArgs};
use crate::config::Collector;

fn read(sync_fence: SyncFenceArgs) -> (Option<super::SyncFenceSettings>, Vec<String>) {
    let args = ServeArgs {
        sync_fence,
        ..ServeArgs::default()
    };
    let mut collector = Collector::default();
    let settings = sync_fence_settings(&mut collector, &args);
    let problems = collector
        .problems
        .iter()
        .map(|problem| format!("{}: {}", problem.variable, problem.reason))
        .collect();
    (settings, problems)
}

#[test]
fn the_defaults_list_the_fleet_through_kubernetes() {
    let (settings, problems) = read(SyncFenceArgs::default());

    let settings = settings.unwrap();
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.margin, DEFAULT_SYNC_FENCE_MARGIN);
    assert_eq!(settings.hard_bound, Duration::from_secs(15));
    assert_eq!(
        settings.discovery,
        PodDiscovery::Kubernetes {
            namespace: DEFAULT_GATEWAY_NAMESPACE.to_owned(),
            fleet_label: DEFAULT_GATEWAY_FLEET_LABEL.to_owned(),
        }
    );
}

#[test]
fn static_discovery_reads_the_pods_of_the_setting() {
    let (settings, problems) = read(SyncFenceArgs {
        pod_discovery: Some("static".to_owned()),
        static_pods: Some("gw-1=127.0.0.1:9090,gw-2=127.0.0.1:9091".to_owned()),
        margin: Some("250ms".to_owned()),
        hard_bound: Some("5s".to_owned()),
        ..SyncFenceArgs::default()
    });

    let settings = settings.unwrap();
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.margin, Duration::from_millis(250));
    assert_eq!(settings.hard_bound, Duration::from_secs(5));
    assert!(matches!(settings.discovery, PodDiscovery::Static(_)));
}

#[rstest]
#[case(None)]
#[case(Some(" "))]
fn static_discovery_without_pods_names_the_variable(#[case] pods: Option<&str>) {
    let (settings, problems) = read(SyncFenceArgs {
        pod_discovery: Some("static".to_owned()),
        static_pods: pods.map(str::to_owned),
        ..SyncFenceArgs::default()
    });

    assert!(settings.is_none());
    assert_eq!(problems.len(), 1);
    assert!(problems[0].starts_with("SYNC_FENCE_STATIC_PODS: is required"));
}

#[test]
fn a_malformed_static_pod_names_the_variable_and_the_entry() {
    let (_settings, problems) = read(SyncFenceArgs {
        pod_discovery: Some("static".to_owned()),
        static_pods: Some("gateway".to_owned()),
        ..SyncFenceArgs::default()
    });

    assert!(problems[0].starts_with("SYNC_FENCE_STATIC_PODS:"));
    assert!(problems[0].contains("gateway"));
}

#[test]
fn an_unknown_discovery_names_the_variable() {
    let (_settings, problems) = read(SyncFenceArgs {
        pod_discovery: Some("dns".to_owned()),
        ..SyncFenceArgs::default()
    });

    assert!(problems[0].starts_with("SYNC_FENCE_POD_DISCOVERY:"));
}

#[rstest]
#[case("0s")]
#[case("31s")]
#[case("soon")]
fn a_margin_out_of_range_names_the_variable(#[case] margin: &str) {
    let (_settings, problems) = read(SyncFenceArgs {
        margin: Some(margin.to_owned()),
        ..SyncFenceArgs::default()
    });

    assert!(problems[0].starts_with("SYNC_FENCE_MARGIN:"));
}

#[rstest]
#[case("2s")]
#[case("31s")]
fn a_hard_bound_out_of_range_names_the_variable(#[case] bound: &str) {
    let (_settings, problems) = read(SyncFenceArgs {
        hard_bound: Some(bound.to_owned()),
        ..SyncFenceArgs::default()
    });

    assert!(problems[0].starts_with("FRESHNESS_HARD_BOUND:"));
}

#[rstest]
#[case("Iam")]
#[case("iam/other")]
#[case("")]
fn a_namespace_that_is_no_dns_name_is_refused(#[case] namespace: &str) {
    let (_settings, problems) = read(SyncFenceArgs {
        namespace: Some(namespace.to_owned()),
        ..SyncFenceArgs::default()
    });

    assert!(problems[0].starts_with("GATEWAY_NAMESPACE:"));
}

#[rstest]
#[case("part-of")]
#[case("a=b&watch=true")]
#[case("a=b/c")]
fn a_fleet_label_that_is_no_selector_is_refused(#[case] label: &str) {
    let (_settings, problems) = read(SyncFenceArgs {
        fleet_label: Some(label.to_owned()),
        ..SyncFenceArgs::default()
    });

    assert!(problems[0].starts_with("GATEWAY_FLEET_LABEL:"));
}
