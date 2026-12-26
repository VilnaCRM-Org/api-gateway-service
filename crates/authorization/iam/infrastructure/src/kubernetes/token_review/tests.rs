use std::time::Duration;

use iam_domain::{Credential, ReviewedServiceAccount, ServiceAccountReview as _, TokenRejection};
use rstest::rstest;

use super::{KubernetesTokenReviewer, MAX_BODY};
use crate::http_stub::{Stub, answering, response};
use crate::kubernetes::{KubernetesSettings, KubernetesSetupError};

const TOKEN: &str = "head.presented-token.signature";

fn settings(api_base: &str) -> KubernetesSettings {
    KubernetesSettings {
        api_base: api_base.to_owned(),
        token_file: None,
        ca_file: None,
        watch_timeout: Duration::from_secs(30),
    }
}

fn reviewer(stub: &Stub) -> KubernetesTokenReviewer {
    KubernetesTokenReviewer::new(&settings(&format!("http://127.0.0.1:{}/", stub.port))).unwrap()
}

async fn review_of(status: &str, body: &str) -> Result<ReviewedServiceAccount, TokenRejection> {
    let stub = answering(response(status, body)).await;
    reviewer(&stub)
        .review(&Credential::new(TOKEN.to_owned()), "iam-control")
        .await
}

const ACCEPTED: &str = r#"{"status":{"authenticated":true,"audiences":["iam-control"],"user":{"username":"system:serviceaccount:users:route","extra":{"authentication.kubernetes.io/pod-name":["route-1"]}}}}"#;

#[tokio::test]
async fn the_token_and_the_audience_are_posted_with_the_bearer_token_of_the_pod() {
    let stub = answering(response("201 Created", ACCEPTED)).await;
    let own = std::env::temp_dir().join(format!("review-token-{}", stub.port));
    std::fs::write(&own, "own-token\n").unwrap();
    let mut settings = settings(&format!("http://127.0.0.1:{}", stub.port));
    settings.token_file = Some(own.clone());
    let reviewer = KubernetesTokenReviewer::new(&settings).unwrap();

    let account = reviewer
        .review(&Credential::new(TOKEN.to_owned()), "iam-control")
        .await
        .unwrap();

    std::fs::remove_file(&own).unwrap();
    assert_eq!(
        account,
        ReviewedServiceAccount {
            username: "system:serviceaccount:users:route".to_owned(),
            audiences: vec!["iam-control".to_owned()],
            pod_bound: true,
        }
    );
    let request = stub.heads().remove(0);
    assert!(request.starts_with("POST /apis/authentication.k8s.io/v1/tokenreviews HTTP/1.1\r\n"));
    assert!(request.contains("authorization: Bearer own-token\r\n"));
    assert!(request.contains("content-type: application/json\r\n"));
    assert!(request.ends_with(&format!(
        r#"{{"apiVersion":"authentication.k8s.io/v1","kind":"TokenReview","spec":{{"token":"{TOKEN}","audiences":["iam-control"]}}}}"#
    )));
}

#[rstest]
#[case(r#"{"status":{"authenticated":false,"error":"token has expired"}}"#)]
#[case(r#"{"status":{"error":"unknown"}}"#)]
#[case(r#"{"status":{}}"#)]
#[tokio::test]
async fn a_token_that_the_cluster_does_not_accept_is_invalid(#[case] body: &str) {
    assert_eq!(
        review_of("201 Created", body).await.unwrap_err(),
        TokenRejection::Invalid
    );
}

#[rstest]
#[case(r#"{"status":{"authenticated":true,"user":{"username":"u"}}}"#)]
#[case(r#"{"status":{"authenticated":true,"user":{"username":"u","extra":{"authentication.kubernetes.io/pod-name":[]}}}}"#)]
#[case(r#"{"status":{"authenticated":true,"user":{"username":"u","extra":{"authentication.kubernetes.io/pod-name":[""]}}}}"#)]
#[tokio::test]
async fn a_token_without_a_pod_is_not_pod_bound(#[case] body: &str) {
    let reviewed = review_of("200 OK", body).await.unwrap();

    assert!(!reviewed.pod_bound);
    assert_eq!(reviewed.username, "u");
    assert_eq!(reviewed.audiences, Vec::<String>::new());
}

#[rstest]
#[case("401 Unauthorized", ACCEPTED)]
#[case("403 Forbidden", ACCEPTED)]
#[case("500 Internal Server Error", ACCEPTED)]
#[case("201 Created", "no json")]
#[case("201 Created", "{}")]
#[tokio::test]
async fn an_answer_that_is_no_review_is_unavailable_and_never_an_account(
    #[case] status: &str,
    #[case] body: &str,
) {
    assert_eq!(
        review_of(status, body).await.unwrap_err(),
        TokenRejection::Unavailable
    );
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_limit() {
    let padded = |length: usize| {
        let padding = length.saturating_sub(ACCEPTED.len());
        format!("{ACCEPTED}{}", " ".repeat(padding))
    };

    assert!(review_of("201 Created", &padded(MAX_BODY)).await.is_ok());
    assert_eq!(
        review_of("201 Created", &padded(MAX_BODY.saturating_add(1)))
            .await
            .unwrap_err(),
        TokenRejection::Unavailable
    );
    assert_eq!(MAX_BODY, 262_144);
}

#[tokio::test]
async fn an_unreachable_api_or_an_unreadable_own_token_is_unavailable() {
    let unreachable = KubernetesTokenReviewer::new(&settings("http://127.0.0.1:1")).unwrap();
    let mut no_token = settings("http://127.0.0.1:1");
    no_token.token_file = Some("/nonexistent/token".into());
    let no_token = KubernetesTokenReviewer::new(&no_token).unwrap();

    for reviewer in [unreachable, no_token] {
        assert_eq!(
            reviewer
                .review(&Credential::new(TOKEN.to_owned()), "iam-control")
                .await
                .unwrap_err(),
            TokenRejection::Unavailable
        );
    }
}

#[test]
fn an_unusable_api_base_is_refused_and_the_debug_output_names_the_url_only() {
    for base in ["ftp://api", "http://", "http://two words"] {
        assert!(matches!(
            KubernetesTokenReviewer::new(&settings(base)).unwrap_err(),
            KubernetesSetupError::ApiBase
        ));
    }
    let reviewer = KubernetesTokenReviewer::new(&settings("https://api")).unwrap();
    assert_eq!(
        format!("{reviewer:?}"),
        "KubernetesTokenReviewer { url: https://api/apis/authentication.k8s.io/v1/tokenreviews, .. }"
    );
}
