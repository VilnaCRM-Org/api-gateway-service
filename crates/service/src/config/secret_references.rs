//! `KUBERNETES_SECRETS` and `KUBERNETES_SECRETS_NAMESPACE`: which settings are read from Secrets
//! through the Kubernetes API (Epic 16, ADR 0041).
//!
//! The Secrets lie in a namespace of their own, where no pod can mount them. The values take the
//! place of variables that are not set, before the configuration is validated.

use shared_logging::Sensitive;

use super::{Collector, ConfigErrors};
use crate::cli::{GatewayArgs, MigrateArgs, SecretArgs, ServeArgs};

/// The variable that lists the references.
pub const SECRETS_VARIABLE: &str = "KUBERNETES_SECRETS";

const NAMESPACE_VARIABLE: &str = "KUBERNETES_SECRETS_NAMESPACE";

/// What stands for a value that `check-config` does not read. It is long enough for the cursor key.
const STAND_IN: &str = "not-read-by-check-config-0123456789";

/// What stands for a value that has to be a URL.
const STAND_IN_URL: &str = "rediss://not-read-by-check-config:6379";

/// One value and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretReference {
    /// The variable that takes the value.
    pub variable: &'static str,
    /// The name of the Secret.
    // log-policy: the name of a Secret, never its value
    pub secret: String,
    /// The key in the Secret.
    pub key: String,
}

/// The references of one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretReferences {
    /// `KUBERNETES_SECRETS_NAMESPACE`: the namespace of every Secret.
    pub namespace: String,
    /// `KUBERNETES_SECRETS`: the values, in the order of the variable.
    pub references: Vec<SecretReference>,
}

/// A setting that may come from a Secret.
#[derive(Debug)]
pub struct Slot<'args> {
    /// The name of its variable.
    pub variable: &'static str,
    /// Where the value goes.
    pub value: &'args mut Option<Sensitive<String>>,
    /// What stands for it when it is not read.
    pub stand_in: &'static str,
}

impl<'args> Slot<'args> {
    const fn text(variable: &'static str, value: &'args mut Option<Sensitive<String>>) -> Self {
        Self {
            variable,
            value,
            stand_in: STAND_IN,
        }
    }
}

/// The arguments of a command that has secret settings.
pub trait SecretSettings {
    /// `KUBERNETES_SECRETS` and its namespace.
    fn secrets(&self) -> &SecretArgs;

    /// The settings of the command that may come from a Secret.
    fn slots(&mut self) -> Vec<Slot<'_>>;
}

impl SecretSettings for MigrateArgs {
    fn secrets(&self) -> &SecretArgs {
        &self.secrets
    }

    fn slots(&mut self) -> Vec<Slot<'_>> {
        vec![Slot::text(
            "DATABASE_PASSWORD",
            &mut self.database.database_password,
        )]
    }
}

impl SecretSettings for ServeArgs {
    fn secrets(&self) -> &SecretArgs {
        &self.secrets
    }

    fn slots(&mut self) -> Vec<Slot<'_>> {
        vec![
            Slot::text("DATABASE_PASSWORD", &mut self.database.database_password),
            Slot::text("KAFKA_SASL_PASSWORD", &mut self.kafka.sasl_password),
            Slot::text(
                "KAFKA_PROBE_SASL_PASSWORD",
                &mut self.kafka.probe_sasl_password,
            ),
            Slot::text(
                "ACCESS_LOG_CURSOR_KEY",
                &mut self.access_log_query.cursor_key,
            ),
            Slot::text(
                "ACCESS_LOG_QUERY_PASSWORD",
                &mut self.access_log_query.query_password,
            ),
        ]
    }
}

impl SecretSettings for GatewayArgs {
    fn secrets(&self) -> &SecretArgs {
        &self.service.secrets
    }

    fn slots(&mut self) -> Vec<Slot<'_>> {
        let mut slots = self.service.slots();
        slots.push(Slot::text(
            "KAFKA_BOOTSTRAP_SASL_PASSWORD",
            &mut self.kafka_bootstrap_sasl_password,
        ));
        slots.push(Slot {
            variable: "RATE_LIMIT_STORE_URL",
            value: &mut self.rate_limit_store_url,
            stand_in: STAND_IN_URL,
        });
        slots
    }
}

/// The references of `args`; none when `KUBERNETES_SECRETS` is not set.
///
/// # Errors
///
/// Every reference that is malformed, names a setting that the command does not take from a Secret,
/// or names one that is set already.
pub fn secret_references<A: SecretSettings>(
    args: &mut A,
) -> Result<Option<SecretReferences>, ConfigErrors> {
    let SecretArgs {
        kubernetes_secrets: list,
        kubernetes_secrets_namespace: namespace,
    } = args.secrets().clone();
    let Some(list) = list else {
        return Ok(None);
    };
    let mut collector = Collector::default();
    let namespace = collector.collect(
        NAMESPACE_VARIABLE,
        namespace
            .filter(|name| is_name(name))
            .ok_or_else(|| "must be the name of a namespace".to_owned()),
    );
    let mut slots = args.slots();
    let mut references = Vec::new();
    for entry in list.split(',') {
        let parsed = reference(entry, &mut slots);
        references.extend(collector.collect(SECRETS_VARIABLE, parsed));
    }
    match namespace {
        Some(namespace) if collector.problems.is_empty() => Ok(Some(SecretReferences {
            namespace,
            references,
        })),
        _ => Err(ConfigErrors(collector.problems)),
    }
}

/// Puts a stand-in into every setting that `args` takes from a Secret, for a validation that
/// contacts nothing.
///
/// # Errors
///
/// Those of [`secret_references`].
pub fn stand_in_for_secrets<A: SecretSettings>(args: &mut A) -> Result<(), ConfigErrors> {
    let references = secret_references(args)?.map_or_else(Vec::new, |found| found.references);
    for slot in args.slots() {
        if references
            .iter()
            .any(|reference| reference.variable == slot.variable)
        {
            *slot.value = Some(slot.stand_in.to_owned().into());
        }
    }
    Ok(())
}

/// The reference of `entry`, `VARIABLE=secret/key`. Its slot is taken out of `slots`, so a second
/// reference to it finds none.
fn reference(entry: &str, slots: &mut Vec<Slot<'_>>) -> Result<SecretReference, String> {
    let malformed = || "must be a list such as KAFKA_SASL_PASSWORD=secret/key,...".to_owned();
    let (variable, place) = entry.split_once('=').ok_or_else(malformed)?;
    let (secret, key) = place.split_once('/').ok_or_else(malformed)?;
    if !is_name(secret) || !is_name(key) {
        return Err(malformed());
    }
    let index = slots
        .iter()
        .position(|slot| slot.variable == variable)
        .ok_or("names a setting twice, or one that this command takes from no Secret")?;
    let slot = slots.swap_remove(index);
    if slot.value.is_some() {
        return Err(format!("names {}, which is set as well", slot.variable));
    }
    Ok(SecretReference {
        variable: slot.variable,
        secret: secret.to_owned(),
        key: key.to_owned(),
    })
}

/// Whether `name` can stand in a path as the name of a namespace, a Secret or a key.
fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name.len() <= 253
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests;
