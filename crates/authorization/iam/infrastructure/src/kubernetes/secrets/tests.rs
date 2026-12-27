use std::time::Duration;

use rstest::rstest;

use super::{KubernetesSecretReader, MAX_BODY};
use crate::http_stub::{Stub, answering, response};
use crate::kubernetes::{KubernetesSettings, KubernetesSetupError};

const SECRET: &str = r#"{"kind":"Secret","data":{"password":"czNjcmV0"}}"#;

fn settings(api_base: &str) -> KubernetesSettings {
    KubernetesSettings {
        api_base: api_base.to_owned(),
        token_file: None,
        ca_file: None,
        watch_timeout: Duration::from_secs(30),
    }
}

fn reader(stub: &Stub) -> KubernetesSecretReader {
    let base = format!("http://127.0.0.1:{}/", stub.port);
    KubernetesSecretReader::new(&settings(&base), "keys").unwrap()
}

async fn read_of(status: &str, body: &str, key: &str) -> Result<String, String> {
    let stub = answering(response(status, body)).await;
    reader(&stub)
        .read("iam-gateway", key)
        .await
        .map_err(|error| error.to_string())
}

#[tokio::test]
async fn one_named_secret_is_read_with_the_token_of_the_pod() {
    let stub = answering(response("200 OK", SECRET)).await;
    let own = std::env::temp_dir().join(format!("secret-token-{}", stub.port));
    std::fs::write(&own, "own-token\n").unwrap();
    let mut settings = settings(&format!("http://127.0.0.1:{}", stub.port));
    settings.token_file = Some(own.clone());
    let reader = KubernetesSecretReader::new(&settings, "keys").unwrap();

    let value = reader.read("iam-gateway", "password").await.unwrap();

    std::fs::remove_file(&own).unwrap();
    assert_eq!(value, "czNjcmV0");
    let request = stub.heads().remove(0);
    assert!(request.starts_with("GET /api/v1/namespaces/keys/secrets/iam-gateway HTTP/1.1\r\n"));
    assert!(request.contains("authorization: Bearer own-token\r\n"));
}

#[rstest]
#[case::refused(
    "403 Forbidden",
    SECRET,
    "password",
    "the Kubernetes API answered 403 Forbidden"
)]
#[case::no_secret(
    "200 OK",
    "3",
    "password",
    "the answer of the Kubernetes API is no Secret"
)]
#[case::empty("200 OK", "{}", "password", "the Secret has no such key")]
#[case::another_key("200 OK", SECRET, "url", "the Secret has no such key")]
#[tokio::test]
async fn an_answer_without_the_value_is_an_error_that_shows_none(
    #[case] status: &str,
    #[case] body: &str,
    #[case] key: &str,
    #[case] expected: &str,
) {
    assert_eq!(read_of(status, body, key).await.unwrap_err(), expected);
}

#[tokio::test]
async fn an_answer_is_read_up_to_its_limit() {
    let padded = |length: usize| {
        let padding = length.saturating_sub(SECRET.len());
        format!("{SECRET}{}", " ".repeat(padding))
    };

    assert!(
        read_of("200 OK", &padded(MAX_BODY), "password")
            .await
            .is_ok()
    );
    let longer = padded(MAX_BODY.saturating_add(1));
    assert!(read_of("200 OK", &longer, "password").await.is_err());
    assert_eq!(MAX_BODY, 2_097_152);
}

#[tokio::test]
async fn an_unreachable_api_or_an_unreadable_own_token_is_an_error() {
    let unreachable = KubernetesSecretReader::new(&settings("http://127.0.0.1:1"), "keys").unwrap();
    let mut no_token = settings("http://127.0.0.1:1");
    no_token.token_file = Some("/nonexistent/token".into());
    let no_token = KubernetesSecretReader::new(&no_token, "keys").unwrap();

    assert!(unreachable.read("iam-gateway", "password").await.is_err());
    assert!(no_token.read("iam-gateway", "password").await.is_err());
}

#[test]
fn an_api_base_that_is_no_url_and_a_missing_authority_are_refused() {
    let mut no_authority = settings("https://127.0.0.1:1");
    no_authority.ca_file = Some("/nonexistent/ca.crt".into());

    assert!(matches!(
        KubernetesSecretReader::new(&settings("kubernetes"), "keys"),
        Err(KubernetesSetupError::ApiBase)
    ));
    assert!(KubernetesSecretReader::new(&no_authority, "keys").is_err());
}

#[test]
fn the_debug_form_names_the_place() {
    let reader = KubernetesSecretReader::new(&settings("https://api"), "keys").unwrap();

    assert!(format!("{reader:?}").contains("https://api/api/v1/namespaces/keys/secrets"));
}
