use std::time::Duration;

use iam_infrastructure::{KubernetesSettings, StaticPodLister};

use super::{kubernetes as kubernetes_lister, pod_lister};
use crate::bootstrap::BootstrapError;
use crate::config::{AppEnv, PodDiscovery};

fn kubernetes() -> PodDiscovery {
    PodDiscovery::Kubernetes {
        namespace: "iam".to_owned(),
        fleet_label: "app.kubernetes.io/part-of=iam-gateway".to_owned(),
    }
}

#[tokio::test]
async fn static_discovery_lists_the_configured_pods() {
    let pods = StaticPodLister::parse("gateway-1=127.0.0.1:9090").unwrap();

    let fleet = pod_lister(&PodDiscovery::Static(pods), AppEnv::Prod).unwrap();

    let found = fleet.list().await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name(), "gateway-1");
}

#[tokio::test]
async fn outside_a_cluster_dev_and_test_start_with_a_list_that_fails() {
    for app_env in [AppEnv::Dev, AppEnv::Test] {
        let lister = pod_lister(&kubernetes(), app_env).unwrap();

        assert!(lister.list().await.is_err());
    }
}

#[test]
fn outside_a_cluster_production_does_not_start() {
    let error = pod_lister(&kubernetes(), AppEnv::Prod).unwrap_err();

    assert!(matches!(error, BootstrapError::PodDiscovery(_)));
}

#[test]
fn inside_a_cluster_the_pods_are_listed_through_the_api_client() {
    let settings = KubernetesSettings {
        api_base: "http://127.0.0.1:1".to_owned(),
        token_file: None,
        ca_file: None,
        watch_timeout: Duration::from_secs(30),
    };

    let lister = kubernetes_lister(
        &settings,
        "iam",
        "app.kubernetes.io/part-of=iam-gateway",
        AppEnv::Prod,
    );

    assert!(lister.is_ok());
}
