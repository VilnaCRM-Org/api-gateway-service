use std::time::Duration;

use rstest::rstest;

use super::{GATEWAY_INTERNAL_PORT, KubernetesPodLister, pods_url};
use crate::http_stub::{answering, response};
use crate::kubernetes::{KubernetesSettings, KubernetesSetupError};

fn settings(api_base: &str) -> KubernetesSettings {
    KubernetesSettings {
        api_base: api_base.to_owned(),
        token_file: None,
        ca_file: None,
        watch_timeout: Duration::from_secs(30),
    }
}

#[test]
fn the_list_is_a_consistent_read_by_the_fleet_label() {
    let url = pods_url(
        "https://kubernetes.default.svc",
        "iam",
        "app.kubernetes.io/part-of=iam-gateway",
    )
    .unwrap();

    assert_eq!(
        url.to_string(),
        "https://kubernetes.default.svc/api/v1/namespaces/iam/pods?labelSelector=app.kubernetes.io%2Fpart-of%3Diam-gateway"
    );
    assert!(!url.to_string().contains("resourceVersion"));
}

#[rstest]
#[case("iam", "no-equals")]
#[case("iam", "a=b&watch=true")]
#[case("iam", "=value")]
#[case("iam", "key=")]
#[case("iam", "key=a/b")]
#[case("Iam", "k=v")]
#[case("iam/../kube-system", "k=v")]
fn a_namespace_or_label_that_adds_to_the_request_is_refused(
    #[case] namespace: &str,
    #[case] label: &str,
) {
    assert!(pods_url("http://api", namespace, label).is_none());
}

#[test]
fn an_api_base_that_is_not_http_is_refused() {
    let error =
        KubernetesPodLister::new(&settings("ftp://api"), "iam", "k=v", GATEWAY_INTERNAL_PORT)
            .unwrap_err();

    assert!(matches!(error, KubernetesSetupError::ApiBase));
}

#[tokio::test]
async fn an_api_that_cannot_be_reached_fails_the_list() {
    let lister = KubernetesPodLister::new(
        &settings("http://127.0.0.1:1"),
        "iam",
        "k=v",
        GATEWAY_INTERNAL_PORT,
    )
    .unwrap();

    let result = iam_domain::PodLister::list(&lister).await;

    assert!(result.is_err());
    assert!(format!("{lister:?}").contains("/api/v1/namespaces/iam/pods"));
}

const POD_LIST: &str = r#"{"items":[{"metadata":{"name":"gateway-a"},"status":{"phase":"Running","podIP":"10.0.0.7","containerStatuses":[{"name":"gateway","state":{"running":{}}}]}}]}"#;

#[tokio::test]
async fn the_pods_are_listed_with_the_rotating_bearer_token() {
    let stub = answering(response("200 OK", POD_LIST)).await;
    let token = std::env::temp_dir().join(format!("pods-token-{}", stub.port));
    std::fs::write(&token, "secret-token\n").unwrap();
    let mut settings = settings(&format!("http://127.0.0.1:{}", stub.port));
    settings.token_file = Some(token.clone());
    let lister = KubernetesPodLister::new(&settings, "iam", "k=v", GATEWAY_INTERNAL_PORT).unwrap();

    let pods = iam_domain::PodLister::list(&lister).await.unwrap();

    std::fs::remove_file(&token).unwrap();
    assert_eq!(pods.len(), 1);
    assert_eq!(pods[0].name(), "gateway-a");
    let head = stub.heads().remove(0);
    assert!(head.starts_with("GET /api/v1/namespaces/iam/pods?labelSelector=k%3Dv "));
    assert!(head.contains("authorization: Bearer secret-token\r\n"));
}

#[tokio::test]
async fn an_unreadable_token_file_fails_the_list() {
    let mut settings = settings("http://127.0.0.1:1");
    settings.token_file = Some("/nonexistent/token".into());
    let lister = KubernetesPodLister::new(&settings, "iam", "k=v", GATEWAY_INTERNAL_PORT).unwrap();

    assert!(iam_domain::PodLister::list(&lister).await.is_err());
}

#[tokio::test]
async fn an_api_that_refuses_the_list_fails_it_with_the_status() {
    let stub = answering(response("403 Forbidden", "{}")).await;
    let settings = settings(&format!("http://127.0.0.1:{}", stub.port));
    let lister = KubernetesPodLister::new(&settings, "iam", "k=v", GATEWAY_INTERNAL_PORT).unwrap();

    let error = iam_domain::PodLister::list(&lister).await.unwrap_err();

    assert!(error.0.to_string().contains("403"));
}
