//! `RouteReview`: which hosts, paths and anonymous operations a trusted `ServiceAccount` may
//! register, as people reviewed them in the configuration of IAM (Story 16.7, ADR 0036).

use std::collections::BTreeMap;

use crate::policy::service_account_trust::ServiceAccountTrust;
use crate::route::cors::{CorsDraft, CorsPolicy};
use crate::route::fields::RouteFields;
use crate::route::settings::EnforcementMode;
use crate::upstream::UpstreamParts;
use crate::upstream::settings::{UpstreamFields, UpstreamProtocol, UpstreamSettingsDraft};
use crate::value_object::actor_ref::ActorRef;
use crate::value_object::http_method::HttpMethod;
use crate::value_object::path_pattern::{PathPattern, PathSegment};
use crate::value_object::route_host::RouteHost;
use crate::value_object::service_name::ServiceName;

/// Why a reviewed entry is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidRouteReview {
    /// The entry belongs to no account of the allow-list.
    #[error("{0:?} is no principal of the allow-list")]
    Principal(String),
    /// The entry allows nothing: it needs a host and a path prefix.
    #[error("{0} needs at least one host and one path prefix")]
    Empty(ServiceName),
    /// The host is no lower-case DNS name.
    #[error("{0:?} is not a lower-case host name")]
    Host(String),
    /// The prefix is the root, or no plain path.
    #[error("{0:?} is not a path of literal segments below the root")]
    Prefix(String),
    /// The operation is no `<METHOD> <path pattern>` below a prefix of the entry.
    #[error("{0:?} is not of the form <METHOD> <path> below a path prefix of the same entry")]
    Anonymous(String),
    /// The operation with origins of its own is no `<METHOD> <path pattern>` below a prefix.
    #[error(
        "{0:?} has origins and is not of the form <METHOD> <path> below a path prefix of the same entry"
    )]
    Operation(String),
    /// The origin is no exact `https` origin.
    #[error("{0:?} is not an exact https origin")]
    Origin(String),
    /// The upstream breaks a rule of the API.
    #[error("the upstream of {0} is invalid: {1}")]
    Upstream(ServiceName, String),
    /// Two principals share a path of one host, so either could take over routes of the other.
    #[error("{0} and {1} both reach {2}")]
    Overlap(ServiceName, ServiceName, String),
}

/// The Kubernetes Service that the routes of a principal forward to, in the namespace of its
/// account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedUpstream {
    /// The name of the Kubernetes Service.
    pub service: String,
    /// Its port.
    pub port: i64,
    /// Whether the service receives the credentials of the caller.
    pub forward_credentials: bool,
}

/// The unvalidated entry of one principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedRoutesDraft {
    /// The hosts it may write routes on.
    pub hosts: Vec<String>,
    /// The paths at or below which each of its routes lies.
    pub path_prefixes: Vec<String>,
    /// The operations it may open to callers without a token, `<METHOD> <path pattern>` each.
    pub anonymous: Vec<String>,
    /// The browser origins that its routes may allow, exact and with `https`.
    pub origins: Vec<String>,
    /// More browser origins for one operation each, `<METHOD> <path pattern>`. A route that allows
    /// one of them allows no credentials.
    pub operation_origins: BTreeMap<String, Vec<String>>,
    /// Where its routes forward to.
    pub upstream: ReviewedUpstream,
}

/// A method and the path pattern it is used on.
type Operation = (HttpMethod, PathPattern);

/// What one principal may register.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReviewedRoutes {
    hosts: Vec<RouteHost>,
    prefixes: Vec<PathPattern>,
    anonymous: Vec<Operation>,
    origins: Vec<String>,
    operation_origins: Vec<(Operation, Vec<String>)>,
    upstream: UpstreamFields,
}

/// The reviewed entries of the principals of the allow-list.
///
/// A principal of the allow-list without an entry may write no route. An actor that is no such
/// principal (a person, a service with a token of the User service) is not this review's concern:
/// its rights alone decide. The review of an empty allow-list concerns nobody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteReview(BTreeMap<ServiceName, Option<ReviewedRoutes>>);

impl RouteReview {
    /// The review of the accounts of `trust` with the entries of `drafts`, each under the name of
    /// its principal.
    ///
    /// # Errors
    ///
    /// The first [`InvalidRouteReview`].
    pub fn new(
        trust: &ServiceAccountTrust,
        drafts: BTreeMap<String, ReviewedRoutesDraft>,
    ) -> Result<Self, InvalidRouteReview> {
        let mut entries: BTreeMap<ServiceName, Option<ReviewedRoutes>> = trust
            .accounts()
            .map(|(principal, _namespace)| (principal.clone(), None))
            .collect();
        for (name, draft) in drafts {
            let (principal, namespace) = trust
                .accounts()
                .find(|(principal, _namespace)| principal.as_str() == name)
                .ok_or(InvalidRouteReview::Principal(name))?;
            let entry = ReviewedRoutes::new(principal, namespace, &draft)?;
            check_apart(&entries, principal, &entry)?;
            entries.insert(principal.clone(), Some(entry));
        }
        Ok(Self(entries))
    }

    /// Whether `actor` may write the route `after` over `before`: both lie in the entry of the
    /// principal, the origins of `after` are reviewed and it keeps every rate policy of `before`,
    /// or the actor is not under review.
    #[must_use]
    pub fn admits(
        &self,
        actor: &ActorRef,
        before: Option<&RouteFields>,
        after: &RouteFields,
    ) -> bool {
        self.allows(actor, |entry| {
            entry.reaches(after)
                && entry.allows_origins_of(after)
                && before.is_none_or(|before| entry.reaches(before) && keeps_limits(before, after))
        })
    }

    /// Whether `actor` may delete `route`: it lies in the entry of the principal and nobody put a
    /// rate policy on it, or the actor is not under review.
    #[must_use]
    pub fn releases(&self, actor: &ActorRef, route: &RouteFields) -> bool {
        self.allows(actor, |entry| {
            entry.reaches(route) && route.rate_policies().is_empty()
        })
    }

    /// Whether a route of `actor` may forward to `upstream`: it is the one that the bootstrap
    /// declared for the principal, or the actor is not under review.
    #[must_use]
    pub fn forwards(&self, actor: &ActorRef, upstream: &UpstreamParts) -> bool {
        self.allows(actor, |entry| {
            upstream.system && &upstream.name == entry.upstream.name()
        })
    }

    /// Whether the actor is not under review, or has an entry that satisfies `rule`.
    fn allows(&self, actor: &ActorRef, rule: impl FnOnce(&ReviewedRoutes) -> bool) -> bool {
        self.entry_of(actor)
            .is_none_or(|entry| entry.as_ref().is_some_and(rule))
    }

    /// Whether the review itself allows `actor` to write the route `after` over `before`, although
    /// one of them is anonymous: `after` needs a token, or each of its operations is reviewed as
    /// anonymous. A route that only audits, before or after, always needs `iam:route:anonymous`.
    #[must_use]
    pub fn opens(
        &self,
        actor: &ActorRef,
        before: Option<&RouteFields>,
        after: &RouteFields,
    ) -> bool {
        let audits = |fields: &RouteFields| fields.enforcement() == EnforcementMode::Audit;
        if before.is_some_and(audits) || audits(after) {
            return false;
        }
        self.entry_of(actor)
            .and_then(Option::as_ref)
            .is_some_and(|entry| !after.flags().anonymous() || entry.is_anonymous(after))
    }

    /// The upstream of each principal with an entry, under the name of the principal.
    pub fn upstreams(&self) -> impl Iterator<Item = &UpstreamFields> {
        self.0.values().flatten().map(|entry| &entry.upstream)
    }

    /// The entry of the principal that acts; `None` when the actor is not under review.
    fn entry_of(&self, actor: &ActorRef) -> Option<&Option<ReviewedRoutes>> {
        match actor {
            ActorRef::Service(name) => self.0.get(name),
            ActorRef::User(_) | ActorRef::System(_) => None,
        }
    }
}

impl ReviewedRoutes {
    fn new(
        principal: &ServiceName,
        namespace: &str,
        draft: &ReviewedRoutesDraft,
    ) -> Result<Self, InvalidRouteReview> {
        if draft.hosts.is_empty() || draft.path_prefixes.is_empty() {
            return Err(InvalidRouteReview::Empty(principal.clone()));
        }
        let hosts = draft
            .hosts
            .iter()
            .map(|host| {
                RouteHost::new(host).map_err(|_error| InvalidRouteReview::Host(host.clone()))
            })
            .collect::<Result<_, _>>()?;
        let prefixes = draft
            .path_prefixes
            .iter()
            .map(|text| prefix(text))
            .collect::<Result<Vec<_>, _>>()?;
        let anonymous = draft
            .anonymous
            .iter()
            .map(|text| {
                operation(text, &prefixes)
                    .ok_or_else(|| InvalidRouteReview::Anonymous(text.clone()))
            })
            .collect::<Result<_, _>>()?;
        let operation_origins = draft
            .operation_origins
            .iter()
            .map(|(text, own)| {
                let operation = operation(text, &prefixes)
                    .ok_or_else(|| InvalidRouteReview::Operation(text.clone()))?;
                Ok((operation, origins(own)?))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            hosts,
            prefixes,
            anonymous,
            origins: origins(&draft.origins)?,
            operation_origins,
            upstream: upstream(principal, namespace, &draft.upstream)?,
        })
    }

    /// Whether the route lies on a host and at or below a prefix of the entry.
    fn reaches(&self, fields: &RouteFields) -> bool {
        self.hosts.contains(fields.host())
            && self
                .prefixes
                .iter()
                .any(|prefix| starts_with(fields.path_pattern(), prefix))
    }

    /// Whether the route allows reviewed browser origins only: those of the entry, and without
    /// credentials also those that every operation of the route has of its own.
    fn allows_origins_of(&self, fields: &RouteFields) -> bool {
        fields.cors().is_none_or(|cors| {
            cors.origins().iter().all(|origin| {
                self.origins.contains(origin)
                    || (!cors.allow_credentials() && self.is_own_origin(fields, origin))
            })
        })
    }

    /// Whether `origin` is reviewed for every operation of the route.
    fn is_own_origin(&self, fields: &RouteFields, origin: &String) -> bool {
        fields.methods().iter().all(|&method| {
            self.operation_origins.iter().any(|(operation, origins)| {
                is_operation(operation, method, fields) && origins.contains(origin)
            })
        })
    }

    /// Whether every operation of the route is reviewed as anonymous.
    fn is_anonymous(&self, fields: &RouteFields) -> bool {
        fields.methods().iter().all(|&method| {
            self.anonymous
                .iter()
                .any(|operation| is_operation(operation, method, fields))
        })
    }
}

/// Whether `operation` is `method` on the path of the route.
fn is_operation(operation: &Operation, method: HttpMethod, fields: &RouteFields) -> bool {
    let (known, path) = operation;
    *known == method && path.same_shape(fields.path_pattern())
}

/// Whether `after` still has every rate policy of `before`.
fn keeps_limits(before: &RouteFields, after: &RouteFields) -> bool {
    before
        .rate_policies()
        .iter()
        .all(|policy| after.rate_policies().contains(policy))
}

/// The origins, each by the rule of the CORS policy of a route.
fn origins(texts: &[String]) -> Result<Vec<String>, InvalidRouteReview> {
    for text in texts {
        CorsPolicy::new(CorsDraft {
            origins: vec![text.clone()],
            methods: Vec::new(),
            headers: Vec::new(),
            allow_credentials: false,
            max_age_seconds: 0,
        })
        .map_err(|_errors| InvalidRouteReview::Origin(text.clone()))?;
    }
    Ok(texts.to_vec())
}

/// The path prefix `text`: literal segments only, at least one, and none that a server could
/// resolve to another path (`.`, `..` or an escape).
fn prefix(text: &str) -> Result<PathPattern, InvalidRouteReview> {
    PathPattern::new(text)
        .ok()
        .filter(|path| !path.segments().is_empty() && path.segments().iter().all(is_plain))
        .ok_or_else(|| InvalidRouteReview::Prefix(text.to_owned()))
}

/// Whether the segment is literal and means itself.
fn is_plain(segment: &PathSegment) -> bool {
    matches!(segment, PathSegment::Literal(text) if is_plain_text(text))
}

fn is_plain_text(text: &str) -> bool {
    !matches!(text, "." | "..") && !text.contains('%')
}

/// The operation `<METHOD> <path pattern>`, when it lies below one of `prefixes`.
fn operation(text: &str, prefixes: &[PathPattern]) -> Option<Operation> {
    let (method, path) = text.split_once(' ')?;
    let method = HttpMethod::parse(method)?;
    let path = PathPattern::new(path).ok()?;
    let below = prefixes.iter().any(|prefix| starts_with(&path, prefix));
    below.then_some((method, path))
}

/// Whether `path` is `prefix` or lies below it: its first segments are those of the prefix, as
/// literals, and the rest of it cannot lead back up.
fn starts_with(path: &PathPattern, prefix: &PathPattern) -> bool {
    path.segments().starts_with(prefix.segments())
        && path.segments().iter().all(|segment| match segment {
            PathSegment::Literal(text) => is_plain_text(text),
            PathSegment::Parameter(_) | PathSegment::CatchAll(_) => true,
        })
}

/// The upstream of `principal`: it has the name of the principal, serves the catalogue service of
/// that name and lives in the namespace of the account.
fn upstream(
    principal: &ServiceName,
    namespace: &str,
    reviewed: &ReviewedUpstream,
) -> Result<UpstreamFields, InvalidRouteReview> {
    let draft = UpstreamSettingsDraft {
        namespace: namespace.to_owned(),
        service_name: reviewed.service.clone(),
        catalog_service: principal.to_string(),
        port: reviewed.port,
        protocol: UpstreamProtocol::Http1,
        forward_credentials: reviewed.forward_credentials,
        connect_timeout_ms: 1_000,
        response_timeout_ms: 30_000,
        concurrency_limit: 1_024,
        retry_budget_percent: 0,
        outlier_threshold: 5,
    };
    UpstreamFields::new(principal.as_str(), &draft).map_err(|errors| {
        let reasons: Vec<String> = errors.iter().map(ToString::to_string).collect();
        InvalidRouteReview::Upstream(principal.clone(), reasons.join(" "))
    })
}

/// Refuses an entry that shares a path of a host with the entry of another principal.
fn check_apart(
    entries: &BTreeMap<ServiceName, Option<ReviewedRoutes>>,
    principal: &ServiceName,
    entry: &ReviewedRoutes,
) -> Result<(), InvalidRouteReview> {
    for (other, known) in entries {
        let Some(known) = known else { continue };
        let shared_host = entry.hosts.iter().find(|host| known.hosts.contains(host));
        let shared_path = entry.prefixes.iter().find(|mine| {
            known
                .prefixes
                .iter()
                .any(|theirs| starts_with(mine, theirs) || starts_with(theirs, mine))
        });
        if let (Some(host), Some(path)) = (shared_host, shared_path) {
            return Err(InvalidRouteReview::Overlap(
                other.clone(),
                principal.clone(),
                format!("{host}{path}"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
