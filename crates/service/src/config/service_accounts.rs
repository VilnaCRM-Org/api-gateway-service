//! `SERVICE_ACCOUNT_AUDIENCE` and `SERVICE_ACCOUNT_ALLOWLIST`: which `ServiceAccount` tokens of the
//! cluster the management API accepts (Story 16.7, ADR 0036).

use iam_domain::{ServiceAccountBinding, ServiceAccountTrust};

use super::{Collector, ConfigProblem, Parsed, ServiceAccountArgs};

/// The trust in the listed accounts; none when neither variable is set, which accepts no
/// `ServiceAccount` token and asks the Kubernetes API nothing.
///
/// One variable without the other is a problem of the missing one.
pub(super) fn service_account_trust(
    collector: &mut Collector,
    args: &ServiceAccountArgs,
) -> Option<ServiceAccountTrust> {
    let audience = args
        .audience
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let allowlist = args
        .allowlist
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match (audience, allowlist) {
        (None, None) => None,
        (Some(audience), Some(allowlist)) => {
            collector.collect("SERVICE_ACCOUNT_ALLOWLIST", trust(audience, allowlist))
        }
        (Some(_), None) => missing(
            collector,
            "SERVICE_ACCOUNT_ALLOWLIST",
            "SERVICE_ACCOUNT_AUDIENCE",
        ),
        (None, Some(_)) => missing(
            collector,
            "SERVICE_ACCOUNT_AUDIENCE",
            "SERVICE_ACCOUNT_ALLOWLIST",
        ),
    }
}

fn missing(
    collector: &mut Collector,
    variable: &'static str,
    other: &str,
) -> Option<ServiceAccountTrust> {
    collector.problems.push(ConfigProblem {
        variable,
        reason: format!("is required when {other} is set"),
    });
    None
}

/// The trust of a comma-separated list of `<name>=system:serviceaccount:<namespace>:<name>`.
fn trust(audience: &str, allowlist: &str) -> Parsed<ServiceAccountTrust> {
    let bindings = allowlist
        .split(',')
        .map(|entry| ServiceAccountBinding::parse(entry.trim()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    ServiceAccountTrust::new(audience.to_owned(), bindings).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
