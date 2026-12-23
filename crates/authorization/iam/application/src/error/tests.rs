use std::error::Error as _;

use iam_domain::{
    AccessLogQueryError, BoundToSubgraph, ConfigChangeRefused, EntityVersion,
    InvalidCatalogueEntry, InvalidEventEnvelope, InvalidIamValue, InvalidRole, InvalidRoute,
    InvalidUpstream, InvalidUserRole, LastAdministratorRefused, ReferencedByRoute, RepositoryError,
    RoleChangeRefused, RouteConflict, RouteId, RouteScopeRefused, ServiceName, TokenRejection,
    UpstreamChangeRefused, UserRoleChangeRefused, VersionConflict,
};
use rstest::rstest;
use shared_application::http::{
    CompositionFailure, CompositionFailures, Problem, TYPE_BLANK, Violation,
};
use test_support::log::LogRecorder;

use super::{
    Confirmation, IamError, TYPE_BOUND_TO_SUBGRAPH, TYPE_FLAG_DOWNGRADE_CONFIRMATION,
    TYPE_LAST_ADMINISTRATOR, TYPE_ORPHAN_CONFIRMATION, TYPE_REFERENCED_BY_ROUTE,
    TYPE_ROUTE_TABLE_CONFLICT, TYPE_SUPERGRAPH_COMPOSITION_FAILED, TYPE_SYSTEM_ENTRY,
};

#[test]
fn not_found_is_the_404_problem_with_its_message_and_is_not_logged() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::NotFound);

    assert_eq!(problem.status, 404);
    assert_eq!(problem.title, "Not Found");
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The requested IAM record was not found.")
    );
    assert_eq!(problem.violations, Vec::<Violation>::new());
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn a_storage_failure_is_the_internal_problem_and_is_logged_once() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::Storage("disk on fire".into()));

    assert_eq!(problem.status, 500);
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(problem.detail, None);
    assert_eq!(problem.violations, Vec::<Violation>::new());
    assert_eq!(recorder.lines().len(), 1);
}

#[test]
fn a_conflict_is_the_409_problem_with_its_message_and_is_not_logged() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::Conflict);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.title, "Conflict");
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The IAM record conflicts with its current state.")
    );
    assert_eq!(problem.violations, Vec::<Violation>::new());
    assert_eq!(recorder.lines().len(), 0);
}

#[rstest]
#[case(RepositoryError::AlreadyExists)]
#[case(RepositoryError::Conflict)]
fn an_existing_or_concurrently_changed_record_is_a_conflict(#[case] repository: RepositoryError) {
    let error = IamError::from(repository);

    assert!(matches!(error, IamError::Conflict));
    assert_eq!(
        error.to_string(),
        "The IAM record conflicts with its current state."
    );
    assert!(error.source().is_none());
}

#[test]
fn a_missing_record_of_the_repository_is_not_found() {
    let error = IamError::from(RepositoryError::NotFound);

    assert!(matches!(error, IamError::NotFound));
    assert_eq!(error.to_string(), "The requested IAM record was not found.");
    assert!(error.source().is_none());
}

#[test]
fn an_unavailable_repository_is_a_storage_failure_that_keeps_the_chain() {
    let error = IamError::from(RepositoryError::Unavailable("disk on fire".into()));

    assert!(matches!(error, IamError::Storage(_)));
    assert_eq!(error.to_string(), "the IAM storage is unavailable");
    let repository = error.source().unwrap();
    assert_eq!(repository.to_string(), "the repository is unavailable");
    assert_eq!(repository.source().unwrap().to_string(), "disk on fire");
}

#[test]
fn a_refused_repository_is_an_internal_failure_that_keeps_the_chain() {
    let error = IamError::from(RepositoryError::Refused("check violation".into()));

    assert!(matches!(error, IamError::Internal(_)));
    let repository = error.source().unwrap();
    assert_eq!(repository.to_string(), "the repository refused the data");
    assert_eq!(repository.source().unwrap().to_string(), "check violation");
}

#[rstest]
#[case::forbidden(
    IamError::Forbidden,
    403,
    "Forbidden",
    "The IAM record cannot be changed through the API."
)]
#[case::permission_denied(
    IamError::PermissionDenied,
    403,
    "Forbidden",
    "The caller lacks the permission this operation needs."
)]
#[case::idempotency_mismatch(
    IamError::IdempotencyMismatch,
    422,
    "Unprocessable Entity",
    "The idempotency key was already used for a different request."
)]
#[case::precondition_required(
    IamError::PreconditionRequired,
    428,
    "Precondition Required",
    "The request must name the version it changes."
)]
#[case::precondition_failed(
    IamError::PreconditionFailed,
    412,
    "Precondition Failed",
    "The request names a version that is not the current version."
)]
fn a_client_error_is_its_problem_with_its_message_and_is_not_logged(
    #[case] error: IamError,
    #[case] status: u16,
    #[case] title: &str,
    #[case] detail: &str,
) {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(error);

    assert_eq!(problem.status, status);
    assert_eq!(problem.title, title);
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(problem.detail.as_deref(), Some(detail));
    assert_eq!(problem.violations, Vec::<Violation>::new());
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn a_missing_version_is_a_required_precondition() {
    let error = IamError::from(VersionConflict::Missing);

    assert!(matches!(error, IamError::PreconditionRequired));
    assert!(error.source().is_none());
}

#[test]
fn a_stale_version_is_a_failed_precondition() {
    let conflict = VersionConflict::Stale {
        expected: EntityVersion::new(3).unwrap(),
        current: EntityVersion::new(4).unwrap(),
    };

    let error = IamError::from(conflict);

    assert!(matches!(error, IamError::PreconditionFailed));
    assert!(error.source().is_none());
}

#[test]
fn unauthenticated_is_the_401_problem_with_a_fixed_message_and_is_not_logged() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::Unauthenticated);

    assert_eq!(problem.status, 401);
    assert_eq!(problem.title, "Unauthorized");
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("A valid bearer token is required.")
    );
    assert_eq!(problem.violations, Vec::<Violation>::new());
    assert_eq!(recorder.lines().len(), 0);
}

#[rstest]
#[case::missing(TokenRejection::Missing)]
#[case::invalid(TokenRejection::Invalid)]
#[case::expired(TokenRejection::Expired)]
#[case::revoked(TokenRejection::Revoked)]
fn every_refused_credential_is_unauthenticated(#[case] rejection: TokenRejection) {
    assert!(matches!(
        IamError::from(rejection),
        IamError::Unauthenticated
    ));
}

#[test]
fn a_credential_that_cannot_be_checked_is_the_503_problem_and_can_be_retried() {
    let error = IamError::from(TokenRejection::Unavailable);

    assert!(!error.is_refusal());
    let problem = Problem::from(error);
    assert_eq!(problem.status, 503);
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The credential cannot be checked at the moment.")
    );
}

#[test]
fn invalid_role_values_are_the_422_problem_with_one_violation_each_sorted_by_property() {
    let (recorder, _guard) = LogRecorder::install();

    let error = IamError::from(vec![
        InvalidRole::DescriptionLength,
        InvalidRole::NameLength,
    ]);
    let problem = Problem::from(error);

    assert_eq!(problem.status, 422);
    assert_eq!(problem.r#type, "/problems/validation-failed");
    assert_eq!(
        problem.violations,
        vec![
            Violation {
                property_path: "description".to_owned(),
                message: "This value must contain 1000 characters or fewer.".to_owned(),
                code: "length".to_owned(),
            },
            Violation {
                property_path: "name".to_owned(),
                message: "This value must contain between 1 and 100 characters.".to_owned(),
                code: "length".to_owned(),
            },
        ]
    );
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn the_message_of_invalid_values_is_fixed() {
    assert_eq!(
        IamError::Invalid(Vec::new()).to_string(),
        "The request holds invalid values."
    );
}

#[test]
fn a_value_that_the_use_case_produced_wrongly_is_the_internal_problem_and_is_logged_once() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::from(InvalidIamValue::AuditTimestamp));

    assert_eq!(problem.status, 500);
    assert_eq!(problem.detail, None);
    assert_eq!(recorder.lines().len(), 1);
}

#[test]
fn an_invalid_envelope_is_an_internal_failure_that_names_its_cause() {
    let error = IamError::from(InvalidEventEnvelope::EventType);

    assert!(matches!(error, IamError::Internal(_)));
    assert_eq!(
        error.to_string(),
        "the IAM use case produced an invalid value"
    );
    assert_eq!(
        error.source().map(ToString::to_string),
        Some(InvalidEventEnvelope::EventType.to_string())
    );
}

#[test]
fn a_system_role_refusal_is_forbidden() {
    let error = IamError::from(RoleChangeRefused::SystemRole);

    assert!(matches!(error, IamError::Forbidden));
}

#[test]
fn a_deleted_role_refusal_is_not_found() {
    let error = IamError::from(RoleChangeRefused::Deleted);

    assert!(matches!(error, IamError::NotFound));
}

#[test]
fn a_missing_version_refusal_is_a_required_precondition() {
    let error = IamError::from(RoleChangeRefused::Version(VersionConflict::Missing));

    assert!(matches!(error, IamError::PreconditionRequired));
}

#[test]
fn a_stale_version_refusal_is_a_failed_precondition() {
    let conflict = VersionConflict::Stale {
        expected: EntityVersion::new(1).unwrap(),
        current: EntityVersion::new(2).unwrap(),
    };

    let error = IamError::from(RoleChangeRefused::Version(conflict));

    assert!(matches!(error, IamError::PreconditionFailed));
}

#[test]
fn a_version_that_cannot_grow_is_an_internal_defect() {
    let invalid = EntityVersion::new(i64::MAX).unwrap().next().unwrap_err();

    let error = IamError::from(RoleChangeRefused::Invalid(invalid));

    assert!(matches!(error, IamError::Internal(_)));
}

#[test]
fn a_revoked_assignment_refusal_is_not_found() {
    let error = IamError::from(UserRoleChangeRefused::Revoked);

    assert!(matches!(error, IamError::NotFound));
}

#[test]
fn an_assignment_refusal_for_the_version_is_a_precondition_error() {
    let stale = VersionConflict::Stale {
        expected: EntityVersion::new(1).unwrap(),
        current: EntityVersion::new(2).unwrap(),
    };

    assert!(matches!(
        IamError::from(UserRoleChangeRefused::Version(VersionConflict::Missing)),
        IamError::PreconditionRequired
    ));
    assert!(matches!(
        IamError::from(UserRoleChangeRefused::Version(stale)),
        IamError::PreconditionFailed
    ));
}

#[test]
fn an_assignment_version_that_cannot_grow_is_an_internal_defect() {
    let invalid = EntityVersion::new(i64::MAX).unwrap().next().unwrap_err();

    let error = IamError::from(UserRoleChangeRefused::Range(invalid));

    assert!(matches!(error, IamError::Internal(_)));
}

#[test]
fn an_expiry_that_is_not_in_the_future_is_one_violation_of_expires_at() {
    let error = IamError::from(UserRoleChangeRefused::Invalid(
        InvalidUserRole::ExpiryNotInFuture,
    ));

    let IamError::Invalid(violations) = error else {
        panic!("a validation error expected: {error:?}");
    };
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].property_path, "expiresAt");
    assert_eq!(violations[0].code, "future");
}

#[test]
fn an_invalid_specification_is_one_violation_of_its_property_with_its_position() {
    use iam_domain::{InvalidSpec, SpecPosition};

    let error = IamError::from(InvalidSpec::Malformed {
        message: "unexpected token".to_owned(),
        position: SpecPosition::LineColumn { line: 3, column: 7 },
    });
    let problem = Problem::from(error);

    assert_eq!(problem.status, 422);
    assert_eq!(
        problem.violations,
        vec![Violation {
            property_path: "sdl".to_owned(),
            message: "unexpected token (line 3, column 7)".to_owned(),
            code: "syntax".to_owned(),
        }]
    );
}

#[rstest]
#[case(
    Confirmation::FlagDowngrade,
    TYPE_FLAG_DOWNGRADE_CONFIRMATION,
    "confirmFlagDowngrade"
)]
#[case(Confirmation::Orphans, TYPE_ORPHAN_CONFIRMATION, "confirmOrphans")]
#[case(
    Confirmation::RetirementOrphans,
    TYPE_ORPHAN_CONFIRMATION,
    "confirmOrphans"
)]
fn a_missing_confirmation_is_the_409_problem_that_lists_what_it_affects(
    #[case] confirmation: Confirmation,
    #[case] problem_type: &str,
    #[case] flag: &str,
) {
    let (recorder, _guard) = LogRecorder::install();
    let item = Violation {
        property_path: "gql:billing:Mutation.pay".to_owned(),
        message: "This key is affected.".to_owned(),
        code: "affected".to_owned(),
    };

    let problem = Problem::from(IamError::ConfirmationRequired(
        confirmation,
        vec![item.clone()],
    ));

    assert_eq!(problem.status, 409);
    assert_eq!(problem.title, "Conflict");
    assert_eq!(problem.r#type, problem_type);
    assert_eq!(confirmation.problem_type(), problem_type);
    assert!(problem.detail.as_deref().unwrap().contains(flag));
    assert_eq!(problem.violations, vec![item]);
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn the_message_of_a_missing_confirmation_is_fixed() {
    assert_eq!(
        IamError::ConfirmationRequired(Confirmation::Orphans, Vec::new()).to_string(),
        "The change needs a confirmation."
    );
}

#[test]
fn an_invalid_catalogue_statement_is_an_internal_failure_that_names_its_cause() {
    let invalid = InvalidCatalogueEntry::OutsideService {
        key: "gql:other:Query.bills".to_owned(),
    };
    let cause = invalid.to_string();

    let error = IamError::from(invalid);

    assert!(matches!(error, IamError::Internal(_)));
    assert_eq!(error.source().map(ToString::to_string), Some(cause));
}

#[test]
fn the_last_administrator_is_the_409_problem_of_its_own_type() {
    let (recorder, _guard) = LogRecorder::install();

    let error = IamError::from(LastAdministratorRefused);
    let problem = Problem::from(error);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.title, "Conflict");
    assert_eq!(problem.r#type, TYPE_LAST_ADMINISTRATOR);
    assert_eq!(
        problem.detail.as_deref(),
        Some(
            "The last active administrator assignment cannot be revoked or given an earlier expiry."
        )
    );
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn a_change_that_the_safeguard_refused_is_the_last_administrator_conflict() {
    let error = IamError::from(RepositoryError::LastAdministrator);

    assert!(matches!(error, IamError::LastAdministrator));
    assert_eq!(Problem::from(error).status, 409);
}

#[test]
fn a_change_that_a_guard_refused_is_a_permission_denial_not_a_protected_record() {
    let error = IamError::from(RepositoryError::Forbidden);

    assert!(matches!(error, IamError::PermissionDenied));
    let problem = Problem::from(error);
    assert_eq!(problem.status, 403);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The caller lacks the permission this operation needs.")
    );
}

#[test]
fn a_system_entry_is_the_409_problem_of_its_own_type() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::SystemEntry);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.title, "Conflict");
    assert_eq!(problem.r#type, TYPE_SYSTEM_ENTRY);
    assert_eq!(
        problem.detail.as_deref(),
        Some("Entries of the iam service and system entries cannot be changed through the API.")
    );
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn an_upstream_that_a_route_references_is_the_409_problem_of_its_own_type() {
    let (recorder, _guard) = LogRecorder::install();

    let error = IamError::from(ReferencedByRoute { count: 2 });
    let problem = Problem::from(error);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.r#type, TYPE_REFERENCED_BY_ROUTE);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The upstream is still referenced by a route.")
    );
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn upstream_violations_name_the_properties_of_the_request() {
    let error = IamError::from(vec![
        InvalidUpstream::NamePattern,
        InvalidUpstream::ServiceFormat,
        InvalidUpstream::OutlierThresholdRange,
        InvalidUpstream::PortRange,
    ]);

    let IamError::Invalid(violations) = error else {
        panic!("expected violations");
    };
    let paths: Vec<_> = violations
        .iter()
        .map(|violation| (violation.property_path.as_str(), violation.code.as_str()))
        .collect();
    assert_eq!(
        paths,
        [
            ("name", "pattern"),
            ("service", "format"),
            ("outlierConsecutiveErrors", "range"),
            ("port", "range"),
        ]
    );
    assert_eq!(
        violations
            .first()
            .map(|violation| violation.message.as_str()),
        Some("This value must be a lower-case service name such as user-service.")
    );
}

#[test]
fn a_renamed_upstream_is_a_violation_of_the_name() {
    let error = IamError::from(UpstreamChangeRefused::Renamed);

    let IamError::Invalid(violations) = error else {
        panic!("expected a violation");
    };
    assert_eq!(violations.len(), 1);
    assert_eq!(violations.first().unwrap().property_path, "name");
    assert_eq!(violations.first().unwrap().code, "renamed");
}

#[rstest]
#[case(ConfigChangeRefused::Deleted, 404)]
#[case(ConfigChangeRefused::Version(VersionConflict::Missing), 428)]
#[case(
    ConfigChangeRefused::Version(VersionConflict::Stale {
        expected: EntityVersion::INITIAL,
        current: EntityVersion::INITIAL,
    }),
    412
)]
#[case(ConfigChangeRefused::Range(InvalidIamValue::EntityVersionRange), 500)]
fn a_refused_change_of_the_gateway_configuration_has_the_status_of_its_cause(
    #[case] refusal: ConfigChangeRefused,
    #[case] status: u16,
) {
    let (_recorder, _guard) = LogRecorder::install();

    assert_eq!(Problem::from(IamError::from(refusal)).status, status);
    assert_eq!(
        Problem::from(IamError::from(UpstreamChangeRefused::Refused(refusal))).status,
        status
    );
}

#[test]
fn the_route_scope_refusals_have_the_status_of_their_cause() {
    let core = ServiceName::new("core").unwrap();
    let billing = ServiceName::new("billing").unwrap();

    assert!(matches!(
        IamError::from(RouteScopeRefused::IamService),
        IamError::SystemEntry
    ));
    assert!(matches!(
        IamError::from(RouteScopeRefused::SystemEntry),
        IamError::SystemEntry
    ));
    assert!(matches!(
        IamError::from(RouteScopeRefused::Missing {
            service: core.clone()
        }),
        IamError::PermissionDenied
    ));
    let IamError::Invalid(violations) = IamError::from(RouteScopeRefused::ServiceMismatch {
        route: core,
        upstream: billing,
    }) else {
        panic!("expected a violation");
    };
    assert_eq!(violations.first().unwrap().property_path, "service");
    assert_eq!(violations.first().unwrap().code, "service_mismatch");
}

#[test]
fn a_route_conflict_is_the_409_problem_of_its_own_type_with_the_conflict_code() {
    let (recorder, _guard) = LogRecorder::install();
    let id = RouteId::parse("0190f2a8-7b3c-7d4e-8f10-1234567890e1").unwrap();

    let error = IamError::from(RouteConflict::SamePattern {
        first: id,
        second: id,
    });
    let problem = Problem::from(error);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.r#type, TYPE_ROUTE_TABLE_CONFLICT);
    assert!(problem.detail.unwrap().contains("same_pattern"));
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn route_violations_name_the_properties_of_the_request() {
    let error = IamError::from(vec![
        InvalidRoute::HostFormat,
        InvalidRoute::BodyLimitRange,
        InvalidRoute::RequestTimeoutRange,
        InvalidRoute::IdleTimeoutRange,
        InvalidRoute::RatePolicyCount,
    ]);

    let IamError::Invalid(violations) = error else {
        panic!("expected violations");
    };
    let paths: Vec<&str> = violations
        .iter()
        .map(|violation| violation.property_path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "host",
            "bodyLimitBytes",
            "requestTimeoutMs",
            "idleTimeoutMs",
            "ratePolicyIds"
        ]
    );
    assert_eq!(violations[0].code, "format");
}

#[test]
fn a_seed_conflict_is_the_409_problem_of_the_system_entry_type_and_names_the_entries() {
    let problem = Problem::from(IamError::SeedConflict("upstream iam-control".to_owned()));

    assert_eq!(problem.status, 409);
    assert_eq!(problem.r#type, TYPE_SYSTEM_ENTRY);
    assert!(
        problem
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("upstream iam-control"))
    );
}

#[test]
fn the_refusals_of_the_unit_of_work_keep_their_problem_type() {
    let referenced = IamError::from(RepositoryError::ReferencedByRoute(ReferencedByRoute {
        count: 1,
    }));
    let table = IamError::from(RepositoryError::RouteTable(RouteConflict::SamePattern {
        first: RouteId::parse("0190f2a8-7b3c-7d4e-8f10-1234567890e0").unwrap(),
        second: RouteId::parse("0190f2a8-7b3c-7d4e-8f10-1234567890e1").unwrap(),
    }));

    assert!(matches!(referenced, IamError::ReferencedByRoute));
    assert!(matches!(
        table,
        IamError::RouteTableConflict {
            code: "same_pattern"
        }
    ));
}

#[rstest]
#[case::timeout(AccessLogQueryError::Timeout, 504)]
#[case::unavailable(AccessLogQueryError::Unavailable, 503)]
fn a_failure_of_the_access_log_store_is_a_gateway_timeout_or_unavailable_problem(
    #[case] failure: AccessLogQueryError,
    #[case] status: u16,
) {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::from(failure));

    assert_eq!(problem.status, status);
    assert_eq!(problem.r#type, TYPE_BLANK);
    assert!(problem.detail.is_some());
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn an_unreadable_propagation_state_is_the_503_problem_with_its_message() {
    let problem = Problem::from(IamError::PropagationUnavailable);

    assert_eq!(problem.status, 503);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The policy propagation state is unavailable.")
    );
}

#[test]
fn the_retirement_confirmation_speaks_of_a_retirement() {
    let activation = Problem::from(IamError::ConfirmationRequired(
        Confirmation::Orphans,
        Vec::new(),
    ));
    let retirement = Problem::from(IamError::ConfirmationRequired(
        Confirmation::RetirementOrphans,
        Vec::new(),
    ));

    assert!(
        activation
            .detail
            .as_deref()
            .unwrap()
            .starts_with("The activation")
    );
    assert!(
        retirement
            .detail
            .as_deref()
            .unwrap()
            .starts_with("The retirement")
    );
}

#[test]
fn a_composition_failure_is_the_422_problem_that_lists_its_errors_and_is_a_refusal() {
    let (recorder, _guard) = LogRecorder::install();
    let failure = CompositionFailure {
        code: "KEY_MISMATCH".to_owned(),
        coordinate: "Role".to_owned(),
        subgraphs: vec!["iam".to_owned(), "stub".to_owned()],
        message: "The entity Role has different key field sets.".to_owned(),
    };
    let error = IamError::CompositionFailed(vec![failure.clone()]);
    assert!(error.is_refusal());

    let problem = Problem::from(error);

    assert_eq!(problem.status, 422);
    assert_eq!(problem.r#type, TYPE_SUPERGRAPH_COMPOSITION_FAILED);
    assert_eq!(problem.r#type, "/problems/supergraph-composition-failed");
    assert_eq!(
        problem.detail.as_deref(),
        Some("The subgraphs do not compose into a supergraph.")
    );
    assert_eq!(
        problem.errors,
        Some(Box::new(CompositionFailures(vec![failure])))
    );
    assert_eq!(problem.violations, Vec::<Violation>::new());
    assert_eq!(recorder.lines().len(), 0);
}

fn failure(code: &str, coordinate: &str, subgraph: &str) -> CompositionFailure {
    CompositionFailure {
        code: code.to_owned(),
        coordinate: coordinate.to_owned(),
        subgraphs: vec![subgraph.to_owned()],
        message: format!("{code} at {coordinate}."),
    }
}

#[test]
fn composition_failures_are_sorted_by_coordinate_then_code_whatever_their_order() {
    let problem = Problem::from(IamError::CompositionFailed(vec![
        failure("UNSUPPORTED_DIRECTIVE", "Query.zeta", "billing"),
        failure("UNSUPPORTED_DIRECTIVE", "Query.alpha", "stub"),
        failure("NOT_FEDERATION_V2", "schema", "audit"),
        failure("UNSUPPORTED_DIRECTIVE", "Query.alpha", "audit"),
        failure("KEY_MISMATCH", "Query.alpha", "iam"),
    ]));

    let order: Vec<(&str, &str, &str)> = problem
        .errors
        .as_ref()
        .unwrap()
        .0
        .iter()
        .map(|item| {
            (
                item.coordinate.as_str(),
                item.code.as_str(),
                item.subgraphs[0].as_str(),
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            ("Query.alpha", "KEY_MISMATCH", "iam"),
            ("Query.alpha", "UNSUPPORTED_DIRECTIVE", "stub"),
            ("Query.alpha", "UNSUPPORTED_DIRECTIVE", "audit"),
            ("Query.zeta", "UNSUPPORTED_DIRECTIVE", "billing"),
            ("schema", "NOT_FEDERATION_V2", "audit"),
        ]
    );
}

#[test]
fn a_trusted_document_beyond_the_limit_is_the_409_problem_of_its_own_type() {
    let (recorder, _guard) = LogRecorder::install();

    let problem = Problem::from(IamError::TrustedDocumentLimit);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.r#type, super::TYPE_TRUSTED_DOCUMENT_LIMIT);
    assert_eq!(
        problem.detail.as_deref(),
        Some("10000 trusted documents are registered; remove one before registering another.")
    );
    assert!(IamError::TrustedDocumentLimit.is_refusal());
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn an_upstream_that_subgraphs_are_bound_to_is_the_409_problem_naming_them() {
    let (recorder, _guard) = LogRecorder::install();
    let refusal = BoundToSubgraph {
        services: vec![
            ServiceName::new("billing").unwrap(),
            ServiceName::new("stub").unwrap(),
        ],
    };

    let error = IamError::from(RepositoryError::BoundToSubgraph(refusal));
    let problem = Problem::from(error);

    assert_eq!(problem.status, 409);
    assert_eq!(problem.r#type, TYPE_BOUND_TO_SUBGRAPH);
    assert_eq!(
        problem.detail.as_deref(),
        Some(
            "The subgraphs billing, stub are bound to this upstream; register them without it or remove them first."
        )
    );
    assert_eq!(recorder.lines().len(), 0);
}

#[test]
fn an_invalid_cursor_is_a_400_that_names_the_parameter_and_not_the_value() {
    let problem = Problem::from(IamError::InvalidCursor);

    assert_eq!(problem.status, 400);
    assert_eq!(
        problem.detail.as_deref(),
        Some("The cursor was not issued by this service.")
    );
    assert_eq!(problem.violations.len(), 1);
    assert_eq!(problem.violations[0].property_path, "after");
    assert_eq!(problem.violations[0].code, "format");
}
