//! The cluster of the scenarios: it confirms every token of its own key, as the `TokenReview` API
//! does (Story 16.7). The integration tests of the service cover the HTTP call itself.

use async_trait::async_trait;
use iam_domain::{Credential, ReviewedServiceAccount, ServiceAccountReview, TokenRejection};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde_json::{Value, json};
use shared_domain::Clock as _;
use shared_infrastructure::clock::SystemClock;

/// The audience of the management API.
pub(crate) const AUDIENCE: &str = "iam-control";

/// The key that only the cluster of the scenarios holds.
const CLUSTER_KEY: &[u8] = b"the key of the scenario cluster";

/// Reviews the tokens of [`token_of`].
#[derive(Debug)]
pub(crate) struct ScenarioCluster;

#[async_trait]
impl ServiceAccountReview for ScenarioCluster {
    async fn review(
        &self,
        credential: &Credential,
        audience: &str,
    ) -> Result<ReviewedServiceAccount, TokenRejection> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.set_audience(&[audience]);
        let key = DecodingKey::from_secret(CLUSTER_KEY).expect("a cluster key");
        let token = decode::<Value>(credential.expose(), &key, &validation)
            .map_err(|_error| TokenRejection::Invalid)?;
        let username = token.claims["sub"]
            .as_str()
            .ok_or(TokenRejection::Invalid)?;
        Ok(ReviewedServiceAccount {
            username: username.to_owned(),
            audiences: vec![audience.to_owned()],
            pod_bound: true,
        })
    }
}

/// A projected token of `account` for the management API, issued now and valid for 10 minutes.
pub(crate) fn token_of(account: &str) -> String {
    let now = SystemClock
        .now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a time after 1970")
        .as_secs();
    let claims = json!({
        "iss": "https://kubernetes.default.svc.cluster.local",
        "aud": [AUDIENCE],
        "sub": account,
        "jti": format!("scenario-{account}"),
        "iat": now,
        "exp": now.saturating_add(600),
    });
    let key = EncodingKey::from_secret(CLUSTER_KEY).expect("a cluster key");
    encode(&Header::new(Algorithm::HS256), &claims, &key).expect("sign the token")
}
