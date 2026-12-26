//! The settings that a command reads from Secrets through the Kubernetes API before it validates its
//! configuration (Epic 16, ADR 0041).

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use iam_infrastructure::{KubernetesSecretReader, KubernetesSettings};
use shared_domain::BoxError;
use tokio::time::Instant;

use crate::config::{
    ConfigErrors, SECRETS_VARIABLE, SecretReference, SecretReferences, SecretSettings,
    secret_references,
};

/// How long the values are asked for. A new pod may have no way to the API in its first seconds, and
/// on a first installation the rights can arrive after the pod.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// The longest time for all values together.
    pub total: Duration,
    /// The pause between two requests for one value.
    pub pause: Duration,
    /// The longest time that one request may take.
    pub timeout: Duration,
}

/// The patience of a pod that starts. Its startup probe has to allow more, or the kubelet stops the pod
/// before the error names the Secret.
pub const STARTING_POD: Patience = Patience {
    total: Duration::from_secs(30),
    pause: Duration::from_secs(1),
    timeout: Duration::from_secs(3),
};

/// Puts the values of the Secrets that `args` refers to into its settings. Nothing happens when it
/// refers to none.
///
/// # Errors
///
/// A problem of the references, or one for each value that could not be read. No error holds a value.
pub fn resolve<A: SecretSettings>(
    args: &mut A,
    api: &KubernetesSettings,
    patience: Patience,
) -> Result<(), ConfigErrors> {
    let Some(found) = secret_references(args)? else {
        return Ok(());
    };
    let values = read_all(&found, api, patience)
        .map_err(|reason| ConfigErrors::of(SECRETS_VARIABLE, reason))?;
    for slot in args.slots() {
        let value = values.iter().find(|(name, _)| *name == slot.variable);
        if let Some((_, value)) = value {
            *slot.value = Some(value.clone());
        }
    }
    Ok(())
}

/// The variable and the value of every reference, or why one of them cannot be read.
fn read_all(
    found: &SecretReferences,
    api: &KubernetesSettings,
    patience: Patience,
) -> Result<Vec<(&'static str, String)>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let reader =
        KubernetesSecretReader::new(api, &found.namespace).map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let started = Instant::now();
        let mut values = Vec::with_capacity(found.references.len());
        for reference in &found.references {
            let encoded = read(&reader, reference, patience, started).await;
            let value = encoded.and_then(|text| decoded(&text)).map_err(|error| {
                format!(
                    "the key {} of the Secret {}/{} cannot be read: {error}",
                    reference.key, found.namespace, reference.secret
                )
            })?;
            values.push((reference.variable, value));
        }
        Ok(values)
    })
}

/// The text behind the base64 of the API.
fn decoded(encoded: &str) -> Result<String, BoxError> {
    STANDARD
        .decode(encoded)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| "the value is no text".into())
}

/// One value, asked for while the patience since `started` lasts; the error is that of the last request.
async fn read(
    reader: &KubernetesSecretReader,
    reference: &SecretReference,
    patience: Patience,
    started: Instant,
) -> Result<String, BoxError> {
    loop {
        let left = patience.total.saturating_sub(started.elapsed());
        let answer = reader.read(&reference.secret, &reference.key);
        let answer = tokio::time::timeout(left.min(patience.timeout), answer)
            .await
            .unwrap_or_else(|_elapsed| Err("the Kubernetes API did not answer in time".into()));
        let left = patience.total.saturating_sub(started.elapsed());
        if answer.is_ok() || left <= patience.pause {
            return answer;
        }
        tokio::time::sleep(patience.pause).await;
    }
}

#[cfg(test)]
mod tests;
