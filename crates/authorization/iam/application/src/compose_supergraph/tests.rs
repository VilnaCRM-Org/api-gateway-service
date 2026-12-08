use std::sync::Arc;
use std::time::{Duration, SystemTime};

use iam_domain::{
    CompositionCode, CompositionError, CompositionErrors, ContentHasher as _, GraphQlSpecStatement,
    ServiceName, SpecStatus, SubgraphName, SupergraphPrintError,
};
use shared_application::http::CompositionFailure;
use test_support::federation::{FakeSubgraphRegistrationRepository, LengthHasher};
use test_support::graphql_spec::FakeGraphQlSpecRepository;

use super::{RegistrationChange, SupergraphCandidate, print_failed};
use crate::error::IamError;
use crate::supergraph_fixtures::{
    IAM_SDL, STUB_KEY_MISMATCH_SDL, STUB_SDL, STUB_WITH_CODE_SDL, activated, composition,
    registration, registrations, routing_url, version, version_id,
};

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_hours(500_000))
        .unwrap()
}

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn specs(versions: &[GraphQlSpecStatement]) -> Arc<FakeGraphQlSpecRepository> {
    let repository = FakeGraphQlSpecRepository::new();
    for statement in versions {
        repository.save(statement).unwrap();
    }
    Arc::new(repository)
}

/// The SDL of the supergraph that the composition activates for `service` and `candidate`.
async fn composed_sdl(
    versions: &[GraphQlSpecStatement],
    registered: &[&str],
    service_name: &str,
    candidate: SupergraphCandidate,
) -> Option<String> {
    let composition = composition(specs(versions), registrations(registered));
    let statement = composition
        .statement(&service(service_name), candidate, at())
        .await
        .unwrap()?;
    let activation = activated(&statement).unwrap();
    Some(activation.sdl.clone())
}

/// The failures of a composition that is refused.
async fn failures(
    versions: &[GraphQlSpecStatement],
    registered: &[&str],
    service_name: &str,
    candidate: SupergraphCandidate,
) -> Vec<CompositionFailure> {
    let composition = composition(specs(versions), registrations(registered));
    let error = composition
        .statement(&service(service_name), candidate, at())
        .await
        .unwrap_err();
    let IamError::CompositionFailed(failures) = error else {
        panic!("a composition failure expected: {error:?}");
    };
    failures
}

fn failure(code: &str, coordinate: &str, subgraphs: &[&str], message: &str) -> CompositionFailure {
    CompositionFailure {
        code: code.to_owned(),
        coordinate: coordinate.to_owned(),
        subgraphs: subgraphs.iter().map(|name| (*name).to_owned()).collect(),
        message: message.to_owned(),
    }
}

#[tokio::test]
async fn a_service_that_is_not_registered_composes_nothing() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("billing", 2, SpecStatus::Draft, 0, "not even GraphQL"),
    ];

    let sdl = composed_sdl(
        &versions,
        &["iam"],
        "billing",
        SupergraphCandidate::Activated(version_id(2)),
    )
    .await;

    assert_eq!(sdl, None);
}

#[tokio::test]
async fn an_activation_composes_the_candidate_with_the_other_registered_subgraphs() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Draft, 0, STUB_SDL),
    ];
    let composition = composition(specs(&versions), registrations(&["iam", "stub"]));

    let statement = composition
        .statement(
            &service("stub"),
            SupergraphCandidate::Activated(version_id(2)),
            at(),
        )
        .await
        .unwrap()
        .unwrap();

    let activation = activated(&statement).unwrap();
    assert_eq!(activation.created_at, at());
    assert_eq!(
        activation.content_hash,
        LengthHasher.hash(activation.sdl.as_bytes())
    );
    assert!(activation.sdl.contains(&format!(
        r#"IAM @join__graph(name: "iam", url: "{}")"#,
        routing_url("iam")
    )));
    assert!(activation.sdl.contains(&format!(
        r#"STUB @join__graph(name: "stub", url: "{}")"#,
        routing_url("stub")
    )));
    assert!(activation.sdl.contains("projects: [Project!]!"));
}

#[tokio::test]
async fn the_candidate_replaces_the_active_versions_of_its_service() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
        version("stub", 3, SpecStatus::Draft, 0, STUB_WITH_CODE_SDL),
    ];

    let with_candidate = composed_sdl(
        &versions,
        &["iam", "stub"],
        "stub",
        SupergraphCandidate::Activated(version_id(3)),
    )
    .await
    .unwrap();

    assert!(with_candidate.contains("code: String!"));
}

#[tokio::test]
async fn every_other_service_takes_part_with_its_latest_active_version() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 5, STUB_WITH_CODE_SDL),
        version("stub", 3, SpecStatus::Active, 3, STUB_SDL),
        version("stub", 4, SpecStatus::Draft, 0, STUB_KEY_MISMATCH_SDL),
    ];

    let sdl = composed_sdl(
        &versions,
        &["iam", "stub"],
        "iam",
        SupergraphCandidate::Activated(version_id(1)),
    )
    .await
    .unwrap();

    assert!(sdl.contains("code: String!"));
}

#[tokio::test]
async fn a_registered_service_without_an_active_version_takes_no_part() {
    let versions = [
        version("stub", 2, SpecStatus::Draft, 0, STUB_SDL),
        version("iam", 1, SpecStatus::Draft, 0, IAM_SDL),
    ];

    let sdl = composed_sdl(
        &versions,
        &["iam", "stub"],
        "stub",
        SupergraphCandidate::Activated(version_id(2)),
    )
    .await
    .unwrap();

    assert!(sdl.contains("STUB @join__graph"));
    assert!(!sdl.contains("IAM @join__graph"));
}

#[tokio::test]
async fn a_different_key_of_an_entity_refuses_the_activation_with_key_mismatch() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
        version("stub", 3, SpecStatus::Draft, 0, STUB_KEY_MISMATCH_SDL),
    ];

    let failures = failures(
        &versions,
        &["iam", "stub"],
        "stub",
        SupergraphCandidate::Activated(version_id(3)),
    )
    .await;

    assert_eq!(
        failures,
        vec![failure(
            "KEY_MISMATCH",
            "Role",
            &["iam", "stub"],
            "The entity Role has different key field sets in the subgraphs iam, stub.",
        )]
    );
}

#[tokio::test]
async fn a_retirement_composes_the_other_subgraphs_without_the_version() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
    ];

    let sdl = composed_sdl(
        &versions,
        &["iam", "stub"],
        "stub",
        SupergraphCandidate::Retired(version_id(2)),
    )
    .await
    .unwrap();

    assert!(sdl.contains("IAM @join__graph"));
    assert!(!sdl.contains("STUB @join__graph"));
}

#[tokio::test]
async fn a_retirement_falls_back_to_the_latest_other_active_version_of_the_service() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_WITH_CODE_SDL),
        version("stub", 3, SpecStatus::Active, 3, STUB_SDL),
    ];

    let sdl = composed_sdl(
        &versions,
        &["iam", "stub"],
        "stub",
        SupergraphCandidate::Retired(version_id(3)),
    )
    .await
    .unwrap();

    assert!(sdl.contains("STUB @join__graph"));
    assert!(sdl.contains("code: String!"));
}

#[tokio::test]
async fn a_retirement_that_leaves_no_active_subgraph_composes_nothing() {
    let versions = [version("stub", 2, SpecStatus::Active, 2, STUB_SDL)];

    let sdl = composed_sdl(
        &versions,
        &["stub"],
        "stub",
        SupergraphCandidate::Retired(version_id(2)),
    )
    .await;

    assert_eq!(sdl, None);
}

#[tokio::test]
async fn a_subgraph_that_is_not_federation_v2_is_a_composition_failure_of_its_schema() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version(
            "stub",
            2,
            SpecStatus::Draft,
            0,
            "type Query {\n  projects: [String!]!\n}\n",
        ),
    ];

    let failures = failures(
        &versions,
        &["iam", "stub"],
        "stub",
        SupergraphCandidate::Activated(version_id(2)),
    )
    .await;

    assert_eq!(
        failures,
        vec![failure(
            "NOT_FEDERATION_V2",
            "schema",
            &["stub"],
            "The subgraph stub must link the Federation v2 specification with @link.",
        )]
    );
}

#[tokio::test]
async fn an_unsupported_directive_is_a_composition_failure_where_it_is_used() {
    let sdl = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\", \"@tag\"])\n\ntype Query {\n  projects: [String!]! @tag(name: \"public\")\n}\n";
    let versions = [version("stub", 2, SpecStatus::Draft, 0, sdl)];

    let failures = failures(
        &versions,
        &["stub"],
        "stub",
        SupergraphCandidate::Activated(version_id(2)),
    )
    .await;

    assert_eq!(
        failures,
        vec![failure(
            "UNSUPPORTED_DIRECTIVE",
            "Query.projects",
            &["stub"],
            "The subgraph stub uses the unsupported federation directive @tag on Query.projects.",
        )]
    );
}

#[tokio::test]
async fn the_parse_failures_of_several_subgraphs_are_sorted_by_coordinate_then_code() {
    let unsupported = "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\", \"@tag\"])\n\ntype Query {\n  projects: [String!]! @tag(name: \"public\")\n}\n";
    let versions = [
        version(
            "alpha",
            1,
            SpecStatus::Active,
            1,
            "type Query {\n  items: [String!]!\n}\n",
        ),
        version("beta", 2, SpecStatus::Draft, 0, unsupported),
    ];

    let failures = failures(
        &versions,
        &["alpha", "beta"],
        "beta",
        SupergraphCandidate::Activated(version_id(2)),
    )
    .await;

    assert_eq!(
        failures,
        vec![
            failure(
                "UNSUPPORTED_DIRECTIVE",
                "Query.projects",
                &["beta"],
                "The subgraph beta uses the unsupported federation directive @tag on Query.projects.",
            ),
            failure(
                "NOT_FEDERATION_V2",
                "schema",
                &["alpha"],
                "The subgraph alpha must link the Federation v2 specification with @link.",
            ),
        ]
    );
}

#[tokio::test]
async fn a_stored_sdl_that_does_not_parse_is_a_validation_failure() {
    let versions = [version("stub", 2, SpecStatus::Draft, 0, "type Query {")];
    let composition = composition(specs(&versions), registrations(&["stub"]));

    let error = composition
        .statement(
            &service("stub"),
            SupergraphCandidate::Activated(version_id(2)),
            at(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Invalid(violations) if violations.len() == 1));
}

#[tokio::test]
async fn a_failing_registration_repository_is_a_storage_failure() {
    let composition = composition(
        specs(&[]),
        Arc::new(FakeSubgraphRegistrationRepository::failing()),
    );

    let error = composition
        .statement(
            &service("stub"),
            SupergraphCandidate::Activated(version_id(2)),
            at(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)));
}

#[tokio::test]
async fn a_failing_specification_repository_is_a_storage_failure() {
    let composition = composition(
        Arc::new(FakeGraphQlSpecRepository::failing()),
        registrations(&["iam", "stub"]),
    );

    let error = composition
        .statement(
            &service("stub"),
            SupergraphCandidate::Retired(version_id(2)),
            at(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, IamError::Storage(_)));
}

#[test]
fn a_supergraph_above_the_limit_is_the_composition_failure_supergraph_too_large() {
    let subgraphs = vec![
        SubgraphName::new(service("stub")),
        SubgraphName::new(service("iam")),
    ];
    let errors = CompositionErrors::new(vec![CompositionError::new(
        CompositionCode::SupergraphTooLarge,
        "supergraph".to_owned(),
        subgraphs,
    )]);

    let error = print_failed(SupergraphPrintError::TooLarge(errors));

    let IamError::CompositionFailed(failures) = error else {
        panic!("a composition failure expected: {error:?}");
    };
    assert_eq!(
        failures,
        vec![failure(
            "SUPERGRAPH_TOO_LARGE",
            "supergraph",
            &["iam", "stub"],
            "The supergraph of the subgraphs iam, stub is larger than 8 MiB.",
        )]
    );
}

#[test]
fn a_composed_subgraph_without_a_routing_url_is_a_defect() {
    let error = print_failed(SupergraphPrintError::MissingRoutingUrl(SubgraphName::new(
        service("stub"),
    )));

    assert!(matches!(error, IamError::Internal(_)));
}

/// The registration of `name` with the routing URL `url`.
fn registered_at(name: &str, url: &str) -> iam_domain::SubgraphRegistration {
    iam_domain::SubgraphRegistration::register(service(name), url, SystemTime::UNIX_EPOCH).unwrap()
}

/// The SDL of the supergraph that the registration change activates, when it composes one.
async fn registration_sdl(
    versions: &[GraphQlSpecStatement],
    registered: &[&str],
    change: &RegistrationChange,
) -> Option<String> {
    let composition = composition(specs(versions), registrations(registered));
    let statement = composition
        .registration_statement(change, at())
        .await
        .unwrap()?;
    Some(activated(&statement).unwrap().sdl.clone())
}

#[tokio::test]
async fn a_new_registration_of_a_service_with_an_active_version_joins_the_supergraph() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
    ];

    let sdl = registration_sdl(
        &versions,
        &["iam"],
        &RegistrationChange::Saved(registration("stub")),
    )
    .await
    .unwrap();

    assert!(sdl.contains(&format!(
        r#"IAM @join__graph(name: "iam", url: "{}")"#,
        routing_url("iam")
    )));
    assert!(sdl.contains(&format!(
        r#"STUB @join__graph(name: "stub", url: "{}")"#,
        routing_url("stub")
    )));
}

#[tokio::test]
async fn a_changed_routing_url_replaces_the_stored_one_in_the_supergraph() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
    ];
    let moved = registered_at("stub", "https://stub.example.com/graphql");

    let sdl = registration_sdl(
        &versions,
        &["iam", "stub"],
        &RegistrationChange::Saved(moved),
    )
    .await
    .unwrap();

    assert!(
        sdl.contains(r#"STUB @join__graph(name: "stub", url: "https://stub.example.com/graphql")"#)
    );
    assert!(!sdl.contains(&routing_url("stub")));
}

#[tokio::test]
async fn a_registration_of_a_service_without_an_active_version_composes_nothing() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Draft, 0, STUB_KEY_MISMATCH_SDL),
    ];

    let saved = registration_sdl(
        &versions,
        &["iam"],
        &RegistrationChange::Saved(registration("stub")),
    )
    .await;
    let removed = registration_sdl(
        &versions,
        &["iam", "stub"],
        &RegistrationChange::Removed(service("stub")),
    )
    .await;

    assert_eq!(saved, None);
    assert_eq!(removed, None);
}

#[tokio::test]
async fn a_removed_registration_leaves_the_supergraph() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_SDL),
    ];

    let sdl = registration_sdl(
        &versions,
        &["iam", "stub"],
        &RegistrationChange::Removed(service("stub")),
    )
    .await
    .unwrap();

    assert!(sdl.contains("IAM @join__graph"));
    assert!(!sdl.contains("STUB @join__graph"));
}

#[tokio::test]
async fn a_removal_after_which_no_registered_service_has_an_sdl_keeps_the_stored_supergraph() {
    let versions = [version("stub", 2, SpecStatus::Active, 2, STUB_SDL)];

    let sdl = registration_sdl(
        &versions,
        &["iam", "stub"],
        &RegistrationChange::Removed(service("stub")),
    )
    .await;

    assert_eq!(sdl, None);
}

#[tokio::test]
async fn a_registration_that_does_not_compose_is_refused_with_its_rules() {
    let versions = [
        version("iam", 1, SpecStatus::Active, 1, IAM_SDL),
        version("stub", 2, SpecStatus::Active, 2, STUB_KEY_MISMATCH_SDL),
    ];
    let composition = composition(specs(&versions), registrations(&["iam"]));

    let error = composition
        .registration_statement(&RegistrationChange::Saved(registration("stub")), at())
        .await
        .unwrap_err();

    let IamError::CompositionFailed(failures) = error else {
        panic!("a composition failure expected: {error:?}");
    };
    assert_eq!(failures[0].code, "KEY_MISMATCH");
    assert_eq!(failures[0].subgraphs, ["iam", "stub"]);
}

#[tokio::test]
async fn a_registration_change_over_failing_repositories_is_a_storage_failure() {
    let versions = [version("stub", 2, SpecStatus::Active, 2, STUB_SDL)];
    let failing_registrations = composition(
        specs(&versions),
        Arc::new(FakeSubgraphRegistrationRepository::failing()),
    );
    let failing_specs = composition(
        Arc::new(FakeGraphQlSpecRepository::failing()),
        registrations(&["stub"]),
    );
    let change = RegistrationChange::Removed(service("stub"));

    let registrations_error = failing_registrations
        .registration_statement(&change, at())
        .await
        .unwrap_err();
    let specs_error = failing_specs
        .registration_statement(&change, at())
        .await
        .unwrap_err();

    assert!(
        matches!(registrations_error, IamError::Storage(_)),
        "{registrations_error:?}"
    );
    assert!(
        matches!(specs_error, IamError::Storage(_)),
        "{specs_error:?}"
    );
}

#[test]
fn a_registration_change_names_its_service_and_keeps_the_registrations_ordered() {
    let saved = RegistrationChange::Saved(registered_at("billing", "http://billing:4001/graphql"));
    let removed = RegistrationChange::Removed(service("iam"));
    let stored = vec![registration("iam"), registration("stub")];

    let after_save: Vec<String> = saved
        .applied_to(stored.clone())
        .iter()
        .map(|registration| registration.parts().service.to_string())
        .collect();
    let after_removal: Vec<String> = removed
        .applied_to(stored)
        .iter()
        .map(|registration| registration.parts().service.to_string())
        .collect();

    assert_eq!(saved.service(), &service("billing"));
    assert_eq!(removed.service(), &service("iam"));
    assert_eq!(after_save, ["billing", "iam", "stub"]);
    assert_eq!(after_removal, ["stub"]);
}
