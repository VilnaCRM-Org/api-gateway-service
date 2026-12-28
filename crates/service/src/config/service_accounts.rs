//! `SERVICE_ACCOUNT_AUDIENCE`, `SERVICE_ACCOUNT_ALLOWLIST` and `SERVICE_ACCOUNT_ROUTES`: which
//! `ServiceAccount` tokens of the cluster the management API accepts, and which routes their
//! holders may register (Story 16.7, ADR 0036).

use std::collections::BTreeMap;

use iam_domain::{
    ReviewedRoutesDraft, ReviewedUpstream, RouteReview, ServiceAccountBinding, ServiceAccountTrust,
};
use serde::Deserialize;

use super::{Collector, ConfigProblem, Parsed, ServiceAccountArgs};

/// The trusted accounts and the review of the routes that they may write.
pub(super) fn service_accounts(
    collector: &mut Collector,
    args: &ServiceAccountArgs,
) -> (Option<ServiceAccountTrust>, RouteReview) {
    let trust = service_account_trust(collector, args);
    let review = route_review(collector, trust.as_ref(), args.routes.as_deref());
    (trust, review)
}

/// The trust in the listed accounts; none when neither variable is set, which accepts no
/// `ServiceAccount` token and asks the Kubernetes API nothing.
///
/// One variable without the other is a problem of the missing one.
fn service_account_trust(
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

/// The reviewed entry of one service principal.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EntryDto {
    hosts: Vec<String>,
    path_prefixes: Vec<String>,
    #[serde(default)]
    anonymous: Vec<String>,
    #[serde(default)]
    origins: Vec<String>,
    #[serde(default)]
    operation_origins: BTreeMap<String, Vec<String>>,
    upstream: UpstreamDto,
}

/// The Kubernetes Service of the entry, in the namespace of its account.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpstreamDto {
    service: String,
    port: u16,
    #[serde(default)]
    forward_credentials: bool,
}

impl From<EntryDto> for ReviewedRoutesDraft {
    fn from(entry: EntryDto) -> Self {
        Self {
            hosts: entry.hosts,
            path_prefixes: entry.path_prefixes,
            anonymous: entry.anonymous,
            origins: entry.origins,
            operation_origins: entry.operation_origins,
            upstream: ReviewedUpstream {
                service: entry.upstream.service,
                port: i64::from(entry.upstream.port),
                forward_credentials: entry.upstream.forward_credentials,
            },
        }
    }
}

/// The review of the routes that the accounts of `trust` may write; without `text` none of them
/// may write any. Entries without a trust are a problem, because they would concern nobody.
fn route_review(
    collector: &mut Collector,
    trust: Option<&ServiceAccountTrust>,
    text: Option<&str>,
) -> RouteReview {
    let text = text.map(str::trim).filter(|text| !text.is_empty());
    let parsed = match (trust, text) {
        (None, None) => return RouteReview::default(),
        // A broken allow-list is a problem of its own variable.
        (None, Some(_)) if !collector.problems.is_empty() => return RouteReview::default(),
        (None, Some(_)) => Err("is only used with SERVICE_ACCOUNT_ALLOWLIST".to_owned()),
        (Some(trust), text) => review(trust, text.unwrap_or("{}")),
    };
    collector
        .collect("SERVICE_ACCOUNT_ROUTES", parsed)
        .unwrap_or_default()
}

/// The review of the JSON object `text`, whose members are named after the principals.
fn review(trust: &ServiceAccountTrust, text: &str) -> Parsed<RouteReview> {
    let entries: BTreeMap<String, EntryDto> =
        serde_json::from_str(text).map_err(|error| format!("is no reviewed list: {error}"))?;
    let drafts = entries
        .into_iter()
        .map(|(name, entry)| (name, entry.into()))
        .collect();
    RouteReview::new(trust, drafts).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
