//! Application error of the IAM context and its conversion to a problem document.

use axum::http::StatusCode;
use iam_domain::{
    AccessLogQueryError, BoundToSubgraph, ConfigChangeRefused, InvalidCatalogueEntry,
    InvalidEventEnvelope, InvalidIamValue, InvalidRole, InvalidRoute, InvalidSpec, InvalidUpstream,
    InvalidUserRole, LastAdministratorRefused, ReferencedByRoute, RepositoryError,
    RoleChangeRefused, RouteConflict, RouteScopeRefused, TokenRejection, UpstreamChangeRefused,
    UserRoleChangeRefused, VersionConflict,
};
use shared_application::http::{
    CompositionFailure, CompositionFailures, Problem, TYPE_BLANK, Violation,
};
use shared_domain::BoxError;

/// The `type` of the 409 problem of an activation that would remove a flag without confirmation.
pub const TYPE_FLAG_DOWNGRADE_CONFIRMATION: &str = "/problems/flag-downgrade-confirmation-required";
/// The `type` of the 409 problem of an activation that would orphan grants without confirmation.
pub const TYPE_ORPHAN_CONFIRMATION: &str = "/problems/orphan-confirmation-required";

/// The `type` of the 409 problem of a change that would leave the platform without an active
/// global administrator.
pub const TYPE_LAST_ADMINISTRATOR: &str = "/problems/last-administrator";

/// The `type` of the 409 problem of a change of an entry of the gateway configuration that IAM
/// manages itself: an entry of the `iam` service or a `system` entry.
pub const TYPE_SYSTEM_ENTRY: &str = "/problems/system-entry";

/// The `type` of the 409 problem of a deletion of an upstream that a route still references.
pub const TYPE_REFERENCED_BY_ROUTE: &str = "/problems/referenced-by-route";

/// The `type` of the 409 problem of a deletion of an upstream that subgraph registrations are still
/// bound to (Story 8.4).
pub const TYPE_BOUND_TO_SUBGRAPH: &str = "/problems/bound-to-subgraph";

/// The `type` of the 409 problem of a route whose host and pattern conflict with a stored route, or
/// whose candidate route table the gateway could not build.
pub const TYPE_ROUTE_TABLE_CONFLICT: &str = "/problems/route-table-conflict";

/// The `type` of the 409 problem of a new trusted document beyond the limit of registered
/// documents (ADR 0034).
pub const TYPE_TRUSTED_DOCUMENT_LIMIT: &str = "/problems/trusted-document-limit";

/// The `type` of the 422 problem of an activation or a retirement whose subgraphs do not compose
/// into a supergraph (ADR 0034).
pub const TYPE_SUPERGRAPH_COMPOSITION_FAILED: &str = "/problems/supergraph-composition-failed";

/// What an activation needs the caller to confirm before it changes the catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    /// Keys would lose the sensitive or the always-audit flag (`confirmFlagDowngrade`).
    FlagDowngrade,
    /// Grants would become inactive because their key leaves the catalogue (`confirmOrphans`).
    Orphans,
    /// A retirement would make grants inactive because their key leaves the catalogue
    /// (`confirmOrphans`).
    RetirementOrphans,
}

impl Confirmation {
    /// The `type` of the problem that asks for the confirmation.
    #[must_use]
    pub const fn problem_type(self) -> &'static str {
        match self {
            Self::FlagDowngrade => TYPE_FLAG_DOWNGRADE_CONFIRMATION,
            Self::Orphans | Self::RetirementOrphans => TYPE_ORPHAN_CONFIRMATION,
        }
    }

    /// The explanation of the problem.
    const fn detail(self) -> &'static str {
        match self {
            Self::FlagDowngrade => {
                "The activation would remove a flag from the listed keys; repeat it with confirmFlagDowngrade to proceed."
            }
            Self::Orphans => {
                "The activation would orphan the listed grants; repeat it with confirmOrphans to proceed."
            }
            Self::RetirementOrphans => {
                "The retirement would orphan the listed grants; repeat it with confirmOrphans to proceed."
            }
        }
    }
}

/// What can go wrong in a command or a query of the IAM context; `architecture.md` section 5.5
/// maps each variant to its HTTP status and GraphQL code.
#[derive(Debug, thiserror::Error)]
pub enum IamError {
    /// The caller presented no bearer token, or one that is malformed, expired, revoked or not
    /// meant for IAM; the message never says which check failed.
    #[error("A valid bearer token is required.")]
    Unauthenticated,
    /// The caller may not change the record, such as a system role.
    #[error("The IAM record cannot be changed through the API.")]
    Forbidden,
    /// The caller holds none of the permission keys the operation needs.
    #[error("The caller lacks the permission this operation needs.")]
    PermissionDenied,
    /// The requested record does not exist.
    #[error("The requested IAM record was not found.")]
    NotFound,
    /// The record already exists or was changed concurrently.
    #[error("The IAM record conflicts with its current state.")]
    Conflict,
    /// The change would revoke the last active global administrator assignment, or give it an
    /// earlier expiry.
    #[error(
        "The last active administrator assignment cannot be revoked or given an earlier expiry."
    )]
    LastAdministrator,
    /// The change would alter an entry of the gateway configuration that IAM manages itself: an
    /// entry of the `iam` service or a `system` entry.
    #[error("Entries of the iam service and system entries cannot be changed through the API.")]
    SystemEntry,
    /// The seed of the gateway configuration finds a non-system entry where IAM's own entry
    /// belongs; the command reports the entries and writes nothing for a seed.
    #[error("The IAM gateway seed conflicts with entries that are not system entries: {0}.")]
    SeedConflict(String),
    /// The upstream is still referenced by a route.
    #[error("The upstream is still referenced by a route.")]
    ReferencedByRoute,
    /// Subgraph registrations are still bound to the upstream; the refusal names them.
    #[error(transparent)]
    BoundToSubgraph(BoundToSubgraph),
    /// A new trusted document would exceed the limit of registered documents.
    #[error("10000 trusted documents are registered; remove one before registering another.")]
    TrustedDocumentLimit,
    /// The route conflicts with another route of its host: the same host and pattern with a
    /// method in common, an anonymous route that shadows a protected one, or a candidate route
    /// table that the gateway could not build.
    #[error("The route conflicts with another route of its host ({code}).")]
    RouteTableConflict {
        /// The machine-readable conflict code.
        code: &'static str,
    },
    /// The change needs a confirmation the request did not give; the violations list the keys or
    /// the grants it affects.
    #[error("The change needs a confirmation.")]
    ConfirmationRequired(Confirmation, Vec<Violation>),
    /// The idempotency key was already used by the same actor for another request in the last 24
    /// hours.
    #[error("The idempotency key was already used for a different request.")]
    IdempotencyMismatch,
    /// An update or a delete names no entity version (`If-Match` or `expectedVersion`).
    #[error("The request must name the version it changes.")]
    PreconditionRequired,
    /// An update or a delete names an entity version that is not the current one.
    #[error("The request names a version that is not the current version.")]
    PreconditionFailed,
    /// The request holds values that break the rules of the record; each violation names its
    /// property.
    #[error("The request holds invalid values.")]
    Invalid(Vec<Violation>),
    /// The cursor of a page of access decisions was not issued by this service, or was changed.
    #[error("The cursor was not issued by this service.")]
    InvalidCursor,
    /// The subgraphs of the registered services, with the candidate version substituted, do not
    /// compose into a supergraph; each failure names its rule, coordinate and subgraphs.
    ///
    /// The failures are the parse failures of every subgraph that is no Federation v2 subgraph or
    /// uses an unsupported directive; the composition rules run only when every subgraph parses,
    /// and then the failures are the broken rules.
    #[error("The subgraphs do not compose into a supergraph.")]
    CompositionFailed(Vec<CompositionFailure>),
    /// The access log store did not answer within `ACCESS_LOG_QUERY_TIMEOUT`; no partial page is
    /// returned.
    #[error("The access log store did not answer within the time a query may take.")]
    AccessLogTimeout,
    /// The access log store refused the connection or answered with an error.
    #[error("The access log store is unavailable.")]
    AccessLogUnavailable,
    /// The Kafka metadata or the gateway pod list that a policy status or a propagation wait
    /// reads cannot be read.
    #[error("The policy propagation state is unavailable.")]
    PropagationUnavailable,
    /// The credential cannot be checked now, because the revocation state or the Kubernetes API
    /// that confirms it cannot be read; the caller is refused and may try again.
    #[error("The credential cannot be checked at the moment.")]
    CredentialUnchecked,
    /// The storage failed.
    #[error("the IAM storage is unavailable")]
    Storage(#[source] BoxError),
    /// A value that the use case itself produced breaks an invariant of the domain; a defect, never
    /// a mistake of the client.
    #[error("the IAM use case produced an invalid value")]
    Internal(#[source] BoxError),
}

impl From<Vec<InvalidRole>> for IamError {
    /// Every violation of a role, as the `property_path` and `code` of the domain give them.
    fn from(violations: Vec<InvalidRole>) -> Self {
        Self::Invalid(
            violations
                .into_iter()
                .map(|violation| Violation {
                    property_path: violation.property_path().to_owned(),
                    message: violation.to_string(),
                    code: violation.code().to_owned(),
                })
                .collect(),
        )
    }
}

impl From<Vec<InvalidUpstream>> for IamError {
    /// Every violation of an upstream, named by the property of the request: the Service is
    /// `service` and the outlier threshold `outlierConsecutiveErrors` on the wire.
    fn from(violations: Vec<InvalidUpstream>) -> Self {
        Self::Invalid(
            violations
                .into_iter()
                .map(|violation| Violation {
                    property_path: upstream_property(violation.property_path()).to_owned(),
                    message: violation.to_string(),
                    code: violation.code().to_owned(),
                })
                .collect(),
        )
    }
}

/// The property of the request that carries the value an upstream violation names.
fn upstream_property(domain: &str) -> &str {
    match domain {
        "serviceName" => "service",
        "outlierThreshold" => "outlierConsecutiveErrors",
        other => other,
    }
}

impl IamError {
    /// Whether no retry can change the failure: only the errors that name a refusal of the use
    /// case are; a storage or availability failure, a concurrent change and every error that
    /// waits on another service are tried again.
    #[must_use]
    pub const fn is_refusal(&self) -> bool {
        !matches!(
            self,
            Self::Storage(_)
                | Self::Conflict
                | Self::PropagationUnavailable
                | Self::CredentialUnchecked
                | Self::AccessLogUnavailable
                | Self::AccessLogTimeout
        )
    }

    /// A violation of one property of the request.
    pub(crate) fn invalid_property(property_path: &str, message: &str, code: &str) -> Self {
        Self::Invalid(vec![Violation {
            property_path: property_path.to_owned(),
            message: message.to_owned(),
            code: code.to_owned(),
        }])
    }
}

impl From<InvalidSpec> for IamError {
    /// The violation of a specification document that cannot become a version, with the position
    /// of the fault in its message.
    fn from(error: InvalidSpec) -> Self {
        Self::Invalid(vec![Violation {
            property_path: error.property_path().to_owned(),
            message: error.to_string(),
            code: error.code().to_owned(),
        }])
    }
}

impl From<InvalidIamValue> for IamError {
    fn from(error: InvalidIamValue) -> Self {
        Self::Internal(Box::new(error))
    }
}

impl From<InvalidCatalogueEntry> for IamError {
    /// A catalogue statement that names a key of another form or service is a defect of the use
    /// case: the keys come from the version, which belongs to the service of the statement.
    fn from(error: InvalidCatalogueEntry) -> Self {
        Self::Internal(Box::new(error))
    }
}

impl From<InvalidEventEnvelope> for IamError {
    fn from(error: InvalidEventEnvelope) -> Self {
        Self::Internal(Box::new(error))
    }
}

impl From<RepositoryError> for IamError {
    fn from(error: RepositoryError) -> Self {
        match error {
            RepositoryError::NotFound => Self::NotFound,
            RepositoryError::Forbidden => Self::PermissionDenied,
            RepositoryError::LastAdministrator => Self::LastAdministrator,
            RepositoryError::AlreadyExists | RepositoryError::Conflict => Self::Conflict,
            RepositoryError::ReferencedByRoute(refusal) => Self::from(refusal),
            RepositoryError::BoundToSubgraph(refusal) => Self::BoundToSubgraph(refusal),
            RepositoryError::RouteTable(conflict) => Self::from(conflict),
            refused @ RepositoryError::Refused(_) => Self::Internal(Box::new(refused)),
            unavailable @ RepositoryError::Unavailable(_) => Self::Storage(Box::new(unavailable)),
        }
    }
}

impl From<AccessLogQueryError> for IamError {
    /// A query that takes too long is a timeout and any other failure of the log store is its
    /// unavailability.
    fn from(error: AccessLogQueryError) -> Self {
        match error {
            AccessLogQueryError::Timeout => Self::AccessLogTimeout,
            AccessLogQueryError::Unavailable => Self::AccessLogUnavailable,
        }
    }
}

impl From<TokenRejection> for IamError {
    /// Every refusal of the credential is [`IamError::Unauthenticated`]; a credential that
    /// cannot be checked is [`IamError::CredentialUnchecked`], which the adapter has logged.
    fn from(rejection: TokenRejection) -> Self {
        match rejection {
            TokenRejection::Unavailable => Self::CredentialUnchecked,
            TokenRejection::Missing
            | TokenRejection::Invalid
            | TokenRejection::Expired
            | TokenRejection::Revoked => Self::Unauthenticated,
        }
    }
}

impl From<VersionConflict> for IamError {
    fn from(conflict: VersionConflict) -> Self {
        match conflict {
            VersionConflict::Missing => Self::PreconditionRequired,
            VersionConflict::Stale { .. } => Self::PreconditionFailed,
        }
    }
}

impl From<RoleChangeRefused> for IamError {
    /// A system role is forbidden, a deleted role is not found, a missing or stale version is a
    /// failed precondition, and a version that cannot grow is a defect.
    fn from(refusal: RoleChangeRefused) -> Self {
        match refusal {
            RoleChangeRefused::SystemRole => Self::Forbidden,
            RoleChangeRefused::Deleted => Self::NotFound,
            RoleChangeRefused::Version(conflict) => Self::from(conflict),
            RoleChangeRefused::Invalid(invalid) => Self::from(invalid),
        }
    }
}

impl From<InvalidUserRole> for IamError {
    /// The violation of an assignment value, with the `property_path` and `code` of the domain.
    fn from(invalid: InvalidUserRole) -> Self {
        Self::Invalid(vec![Violation {
            property_path: invalid.property_path().to_owned(),
            message: invalid.to_string(),
            code: invalid.code().to_owned(),
        }])
    }
}

impl From<LastAdministratorRefused> for IamError {
    fn from(_refusal: LastAdministratorRefused) -> Self {
        Self::LastAdministrator
    }
}

impl From<UserRoleChangeRefused> for IamError {
    /// A revoked assignment is not found, a missing or stale version is a failed precondition, an
    /// expiry that is not in the future is invalid, and a version that cannot grow is a defect.
    fn from(refusal: UserRoleChangeRefused) -> Self {
        match refusal {
            UserRoleChangeRefused::Revoked => Self::NotFound,
            UserRoleChangeRefused::Version(conflict) => Self::from(conflict),
            UserRoleChangeRefused::Range(invalid) => Self::from(invalid),
            UserRoleChangeRefused::Invalid(invalid) => Self::from(invalid),
        }
    }
}

impl From<ConfigChangeRefused> for IamError {
    /// A deleted entry is not found, a missing or stale version is a failed precondition, and a
    /// version that cannot grow is a defect.
    fn from(refusal: ConfigChangeRefused) -> Self {
        match refusal {
            ConfigChangeRefused::Deleted => Self::NotFound,
            ConfigChangeRefused::Version(conflict) => Self::from(conflict),
            ConfigChangeRefused::Range(invalid) => Self::from(invalid),
        }
    }
}

impl From<UpstreamChangeRefused> for IamError {
    /// A new name is a violation of `name`; every other refusal is that of the entry.
    fn from(refusal: UpstreamChangeRefused) -> Self {
        match refusal {
            UpstreamChangeRefused::Renamed => {
                Self::invalid_property("name", &refusal.to_string(), refusal.code())
            }
            UpstreamChangeRefused::Refused(refused) => Self::from(refused),
        }
    }
}

impl From<RouteScopeRefused> for IamError {
    /// An entry of IAM itself is a system entry, a key the caller lacks is a missing permission, and a route
    /// that names another service than its upstream is a violation of `service`.
    fn from(refusal: RouteScopeRefused) -> Self {
        match refusal {
            RouteScopeRefused::IamService | RouteScopeRefused::SystemEntry => Self::SystemEntry,
            RouteScopeRefused::Missing { .. } => Self::PermissionDenied,
            RouteScopeRefused::ServiceMismatch { .. } => {
                Self::invalid_property("service", &refusal.to_string(), refusal.code())
            }
        }
    }
}

impl From<Vec<InvalidRoute>> for IamError {
    /// Every violation of a route, named by the property of the request.
    fn from(violations: Vec<InvalidRoute>) -> Self {
        Self::Invalid(
            violations
                .into_iter()
                .map(|violation| Violation {
                    property_path: route_property(violation.property_path()).to_owned(),
                    message: violation.to_string(),
                    code: violation.code().to_owned(),
                })
                .collect(),
        )
    }
}

/// The property of the request that carries the value a route violation names.
fn route_property(domain: &str) -> &str {
    match domain {
        "bodyLimit" => "bodyLimitBytes",
        "timeouts.requestMs" => "requestTimeoutMs",
        "timeouts.idleMs" => "idleTimeoutMs",
        "ratePolicies" => "ratePolicyIds",
        other => other,
    }
}

impl From<RouteConflict> for IamError {
    fn from(conflict: RouteConflict) -> Self {
        Self::RouteTableConflict {
            code: conflict.code(),
        }
    }
}

impl From<ReferencedByRoute> for IamError {
    fn from(_refusal: ReferencedByRoute) -> Self {
        Self::ReferencedByRoute
    }
}

impl From<IamError> for Problem {
    fn from(error: IamError) -> Self {
        let status = match &error {
            IamError::Unauthenticated => StatusCode::UNAUTHORIZED,
            IamError::Forbidden | IamError::PermissionDenied => StatusCode::FORBIDDEN,
            IamError::NotFound => StatusCode::NOT_FOUND,
            IamError::InvalidCursor => return cursor_problem(&error),
            IamError::Conflict
            | IamError::LastAdministrator
            | IamError::SystemEntry
            | IamError::SeedConflict(_)
            | IamError::ReferencedByRoute
            | IamError::BoundToSubgraph(_)
            | IamError::TrustedDocumentLimit => StatusCode::CONFLICT,
            IamError::AccessLogTimeout => StatusCode::GATEWAY_TIMEOUT,
            IamError::AccessLogUnavailable
            | IamError::PropagationUnavailable
            | IamError::CredentialUnchecked => StatusCode::SERVICE_UNAVAILABLE,
            IamError::IdempotencyMismatch => StatusCode::UNPROCESSABLE_ENTITY,
            IamError::PreconditionRequired => StatusCode::PRECONDITION_REQUIRED,
            IamError::PreconditionFailed => StatusCode::PRECONDITION_FAILED,
            IamError::RouteTableConflict { code } => {
                return Self {
                    r#type: TYPE_ROUTE_TABLE_CONFLICT,
                    ..Self::new(StatusCode::CONFLICT)
                        .with_detail(format!("{error} The conflict code is {code}."))
                };
            }
            IamError::Invalid(violations) => return Self::validation_failed(violations.clone()),
            IamError::CompositionFailed(failures) => {
                return composition_problem(&error, failures.clone());
            }
            IamError::ConfirmationRequired(confirmation, items) => {
                return Self {
                    r#type: confirmation.problem_type(),
                    violations: items.clone(),
                    ..Self::new(StatusCode::CONFLICT).with_detail(confirmation.detail())
                };
            }
            IamError::Storage(_) | IamError::Internal(_) => return Self::internal(&error),
        };
        Self {
            r#type: problem_type(&error),
            ..Self::new(status).with_detail(error.to_string())
        }
    }
}

/// The `type` of a problem that only its status and detail describe: the relative reference of a
/// 409 that clients branch on, `about:blank` for every other error.
const fn problem_type(error: &IamError) -> &'static str {
    match error {
        IamError::LastAdministrator => TYPE_LAST_ADMINISTRATOR,
        IamError::SystemEntry | IamError::SeedConflict(_) => TYPE_SYSTEM_ENTRY,
        IamError::ReferencedByRoute => TYPE_REFERENCED_BY_ROUTE,
        IamError::BoundToSubgraph(_) => TYPE_BOUND_TO_SUBGRAPH,
        IamError::TrustedDocumentLimit => TYPE_TRUSTED_DOCUMENT_LIMIT,
        IamError::Unauthenticated
        | IamError::Forbidden
        | IamError::PermissionDenied
        | IamError::NotFound
        | IamError::Conflict
        | IamError::RouteTableConflict { .. }
        | IamError::ConfirmationRequired(..)
        | IamError::IdempotencyMismatch
        | IamError::PreconditionRequired
        | IamError::PreconditionFailed
        | IamError::Invalid(_)
        | IamError::InvalidCursor
        | IamError::CompositionFailed(_)
        | IamError::AccessLogTimeout
        | IamError::AccessLogUnavailable
        | IamError::PropagationUnavailable
        | IamError::CredentialUnchecked
        | IamError::Storage(_)
        | IamError::Internal(_) => TYPE_BLANK,
    }
}

/// The 400 problem of a cursor that this service did not issue, with a violation that names `after`.
fn cursor_problem(error: &IamError) -> Problem {
    Problem {
        violations: vec![Violation {
            property_path: "after".to_owned(),
            message: "This value is not a valid cursor.".to_owned(),
            code: "format".to_owned(),
        }],
        ..Problem::new(StatusCode::BAD_REQUEST).with_detail(error.to_string())
    }
}

/// The 422 problem of subgraphs that do not compose: its `errors` list the broken rules.
///
/// The failures are sorted by coordinate, then code (ADR 0034), whichever stage found them: the
/// parse failures of the subgraphs arrive in service order and the composition errors in their own
/// order. The sort is stable, so equal keys keep their order.
fn composition_problem(error: &IamError, mut failures: Vec<CompositionFailure>) -> Problem {
    failures.sort_by(|left, right| {
        (&left.coordinate, &left.code).cmp(&(&right.coordinate, &right.code))
    });
    Problem {
        r#type: TYPE_SUPERGRAPH_COMPOSITION_FAILED,
        errors: Some(Box::new(CompositionFailures(failures))),
        ..Problem::new(StatusCode::UNPROCESSABLE_ENTITY).with_detail(error.to_string())
    }
}

#[cfg(test)]
mod tests;
