use std::collections::BTreeMap;

use rstest::rstest;

use super::{CompositionCode, CompositionError, CompositionErrors, SupergraphComposer};
use crate::federation::subgraph::{
    EntityKey, RootTypes, SubgraphField, SubgraphInputValue, SubgraphName, SubgraphSchema,
    SubgraphType, SubgraphTypeKind,
};
use crate::value_object::service_name::ServiceName;

fn name(service: &str) -> SubgraphName {
    SubgraphName::new(ServiceName::new(service).unwrap())
}

fn schema(service: &str, types: Vec<(&str, SubgraphType)>) -> SubgraphSchema {
    SubgraphSchema {
        name: name(service),
        roots: RootTypes::default(),
        types: types
            .into_iter()
            .map(|(type_name, definition)| (type_name.to_owned(), definition))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// A `@shareable` field, so that the definition and type rules are tested apart from the sharing
/// rules.
fn field(field_name: &str, type_ref: &str, arguments: Vec<SubgraphInputValue>) -> SubgraphField {
    SubgraphField {
        name: field_name.to_owned(),
        type_ref: type_ref.to_owned(),
        arguments,
        shareable: true,
        external: false,
    }
}

fn value(value_name: &str, type_ref: &str, default_value: Option<&str>) -> SubgraphInputValue {
    SubgraphInputValue {
        name: value_name.to_owned(),
        type_ref: type_ref.to_owned(),
        default_value: default_value.map(str::to_owned),
    }
}

fn with_fields(kind: SubgraphTypeKind, fields: Vec<SubgraphField>) -> SubgraphType {
    SubgraphType {
        fields,
        ..SubgraphType::new(kind)
    }
}

fn object(fields: Vec<SubgraphField>) -> SubgraphType {
    with_fields(SubgraphTypeKind::Object, fields)
}

fn interface(implements: &[&str], fields: Vec<SubgraphField>) -> SubgraphType {
    SubgraphType {
        implements: implements.iter().map(|&item| item.to_owned()).collect(),
        ..with_fields(SubgraphTypeKind::Interface, fields)
    }
}

fn with_members(kind: SubgraphTypeKind, members: &[&str]) -> SubgraphType {
    SubgraphType {
        members: members.iter().map(|&member| member.to_owned()).collect(),
        ..SubgraphType::new(kind)
    }
}

fn input(input_fields: Vec<SubgraphInputValue>) -> SubgraphType {
    SubgraphType {
        input_fields,
        ..SubgraphType::new(SubgraphTypeKind::InputObject)
    }
}

/// Every error of the composition, whether or not it is an `UNDEFINED_TYPE`.
fn all_errors_of(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    SupergraphComposer::compose(subgraphs)
        .unwrap_err()
        .errors()
        .to_vec()
}

/// The errors of every rule but the reference rule, so that the fixtures of the other rules need
/// not define every type they mention; the reference rule has its own tests.
fn errors_of(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    all_errors_of(subgraphs)
        .into_iter()
        .filter(|error| error.code() != CompositionCode::UndefinedType)
        .collect()
}

fn error(code: CompositionCode, coordinate: &str, services: &[&str]) -> CompositionError {
    CompositionError::new(
        code,
        coordinate.to_owned(),
        services.iter().map(|&service| name(service)).collect(),
    )
}

/// The types that `project` and the shared definitions of the compose tests reference, so that
/// the reference rule has nothing to report.
fn referenced() -> Vec<(&'static str, SubgraphType)> {
    ["Task", "Team", "User", "Entity", "Named"]
        .into_iter()
        .map(|type_name| (type_name, object(vec![field("id", "ID!", Vec::new())])))
        .collect()
}

fn with_referenced(
    mut types: Vec<(&'static str, SubgraphType)>,
) -> Vec<(&'static str, SubgraphType)> {
    types.extend(referenced());
    types
}

fn project(name_type: &str, tasks_arguments: Vec<SubgraphInputValue>) -> SubgraphType {
    object(vec![
        field("id", "ID!", Vec::new()),
        field("name", name_type, Vec::new()),
        field("tasks", "[Task!]!", tasks_arguments),
    ])
}

fn first(default_value: Option<&str>) -> SubgraphInputValue {
    value("first", "Int", default_value)
}

#[rstest]
#[case::type_kind_mismatch(CompositionCode::TypeKindMismatch, "TYPE_KIND_MISMATCH")]
#[case::definition_mismatch(CompositionCode::DefinitionMismatch, "DEFINITION_MISMATCH")]
#[case::field_type_mismatch(CompositionCode::FieldTypeMismatch, "FIELD_TYPE_MISMATCH")]
#[case::argument_mismatch(CompositionCode::ArgumentMismatch, "ARGUMENT_MISMATCH")]
#[case::invalid_field_sharing(CompositionCode::InvalidFieldSharing, "INVALID_FIELD_SHARING")]
#[case::root_field_conflict(CompositionCode::RootFieldConflict, "ROOT_FIELD_CONFLICT")]
#[case::key_mismatch(CompositionCode::KeyMismatch, "KEY_MISMATCH")]
#[case::unresolvable_entity(CompositionCode::UnresolvableEntity, "UNRESOLVABLE_ENTITY")]
#[case::external_not_key(CompositionCode::ExternalNotKey, "EXTERNAL_NOT_KEY")]
#[case::graph_name_conflict(CompositionCode::GraphNameConflict, "GRAPH_NAME_CONFLICT")]
#[case::supergraph_too_large(CompositionCode::SupergraphTooLarge, "SUPERGRAPH_TOO_LARGE")]
#[case::reserved_name(CompositionCode::ReservedName, "RESERVED_NAME")]
#[case::undefined_type(CompositionCode::UndefinedType, "UNDEFINED_TYPE")]
fn every_code_prints_as_the_code_of_the_adr(#[case] code: CompositionCode, #[case] text: &str) {
    assert_eq!(code.as_str(), text);
}

#[rstest]
#[case::type_kind_mismatch(
    CompositionCode::TypeKindMismatch,
    "Status",
    "The type Status has a different kind in the subgraphs billing, stub."
)]
#[case::definition_mismatch(
    CompositionCode::DefinitionMismatch,
    "Status",
    "The type Status has different definitions in the subgraphs billing, stub."
)]
#[case::field_type_mismatch(
    CompositionCode::FieldTypeMismatch,
    "Project.name",
    "The field Project.name has different types in the subgraphs billing, stub."
)]
#[case::argument_mismatch(
    CompositionCode::ArgumentMismatch,
    "Project.tasks(first:)",
    "The argument Project.tasks(first:) differs between the subgraphs billing, stub."
)]
#[case::invalid_field_sharing(
    CompositionCode::InvalidFieldSharing,
    "Project.name",
    "The field Project.name is resolved by the subgraphs billing, stub and must be @shareable in each of them."
)]
#[case::root_field_conflict(
    CompositionCode::RootFieldConflict,
    "Query.projects",
    "The root field Query.projects is resolved by the subgraphs billing, stub; a root field is resolved by one subgraph only."
)]
#[case::key_mismatch(
    CompositionCode::KeyMismatch,
    "Project",
    "The entity Project has different key field sets in the subgraphs billing, stub."
)]
#[case::unresolvable_entity(
    CompositionCode::UnresolvableEntity,
    "Project",
    "The subgraphs billing, stub add fields to the entity Project without a resolvable key."
)]
#[case::external_not_key(
    CompositionCode::ExternalNotKey,
    "Project.name",
    "The field Project.name is @external in the subgraphs billing, stub but is no key field."
)]
#[case::graph_name_conflict(
    CompositionCode::GraphNameConflict,
    "STUB",
    "The subgraphs billing, stub have the same graph name STUB."
)]
#[case::supergraph_too_large(
    CompositionCode::SupergraphTooLarge,
    "supergraph",
    "The supergraph of the subgraphs billing, stub is larger than 8 MiB."
)]
#[case::reserved_name(
    CompositionCode::ReservedName,
    "join__Graph",
    "The subgraphs billing, stub use the name join__Graph, which the supergraph reserves for itself."
)]
#[case::undefined_type(
    CompositionCode::UndefinedType,
    "Missing",
    "The subgraphs billing, stub reference the type Missing, which they do not define."
)]
fn the_message_names_the_rule_the_coordinate_and_the_sorted_subgraphs(
    #[case] code: CompositionCode,
    #[case] coordinate: &str,
    #[case] message: &str,
) {
    let error = error(code, coordinate, &["stub", "billing"]);

    assert_eq!(error.code(), code);
    assert_eq!(error.coordinate(), coordinate);
    assert_eq!(error.subgraphs(), [name("billing"), name("stub")]);
    assert_eq!(error.message(), message);
    assert_eq!(error.to_string(), message);
}

#[test]
fn the_errors_are_sorted_by_coordinate_then_code_then_subgraphs_and_print_every_message() {
    let errors = CompositionErrors::new(vec![
        error(CompositionCode::DefinitionMismatch, "Status", &["b", "c"]),
        error(CompositionCode::TypeKindMismatch, "Status", &["a", "c"]),
        error(CompositionCode::DefinitionMismatch, "Status", &["a", "c"]),
        error(
            CompositionCode::FieldTypeMismatch,
            "Project.name",
            &["a", "b"],
        ),
    ]);

    assert_eq!(
        errors.errors(),
        [
            error(
                CompositionCode::FieldTypeMismatch,
                "Project.name",
                &["a", "b"]
            ),
            error(CompositionCode::TypeKindMismatch, "Status", &["a", "c"]),
            error(CompositionCode::DefinitionMismatch, "Status", &["a", "c"]),
            error(CompositionCode::DefinitionMismatch, "Status", &["b", "c"]),
        ]
    );
    assert_eq!(
        errors.to_string(),
        "The subgraphs do not compose. \
         The field Project.name has different types in the subgraphs a, b. \
         The type Status has a different kind in the subgraphs a, c. \
         The type Status has different definitions in the subgraphs a, c. \
         The type Status has different definitions in the subgraphs b, c."
    );
}

#[test]
fn a_type_that_is_an_enum_in_one_subgraph_and_an_object_in_another_is_a_kind_mismatch() {
    let subgraphs = [
        schema(
            "stub",
            vec![("Status", object(vec![field("code", "Int!", Vec::new())]))],
        ),
        schema(
            "billing",
            vec![(
                "Status",
                with_members(SubgraphTypeKind::Enum, &["OPEN", "CLOSED"]),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::TypeKindMismatch,
            "Status",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn a_kind_mismatch_is_reported_once_and_hides_the_definition_and_field_rules_of_its_type() {
    let subgraphs = [
        schema(
            "stub",
            vec![("Node", object(vec![field("id", "ID!", Vec::new())]))],
        ),
        schema(
            "billing",
            vec![(
                "Node",
                interface(&["Entity"], vec![field("id", "ID", Vec::new())]),
            )],
        ),
        schema(
            "iam",
            vec![(
                "Node",
                interface(&[], vec![field("id", "String", Vec::new())]),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::TypeKindMismatch,
            "Node",
            &["billing", "iam", "stub"]
        )]
    );
}

#[rstest]
#[case::object(SubgraphTypeKind::Object)]
#[case::interface(SubgraphTypeKind::Interface)]
fn a_shared_field_with_different_types_is_a_field_type_mismatch(#[case] kind: SubgraphTypeKind) {
    let subgraphs = [
        schema(
            "stub",
            vec![(
                "Project",
                with_fields(kind, vec![field("name", "String!", Vec::new())]),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Project",
                with_fields(kind, vec![field("name", "String", Vec::new())]),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::FieldTypeMismatch,
            "Project.name",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn a_field_type_mismatch_names_only_the_subgraphs_that_define_the_field_and_hides_its_arguments() {
    let subgraphs = [
        schema(
            "stub",
            vec![("Project", project("String!", vec![first(None)]))],
        ),
        schema(
            "billing",
            vec![(
                "Project",
                object(vec![field("name", "String", vec![first(Some("10"))])]),
            )],
        ),
        schema(
            "iam",
            vec![("Project", object(vec![field("id", "ID!", Vec::new())]))],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::FieldTypeMismatch,
            "Project.name",
            &["billing", "stub"]
        )]
    );
}

#[rstest]
#[case::different_type(vec![value("first", "Int!", None)])]
#[case::different_default(vec![first(Some("20"))])]
#[case::missing_default(vec![first(None)])]
#[case::missing_argument(Vec::new())]
#[case::extra_argument(vec![first(Some("10")), value("after", "String", None)])]
fn a_shared_field_with_different_arguments_is_an_argument_mismatch(
    #[case] arguments: Vec<SubgraphInputValue>,
) {
    let changed_argument = arguments
        .iter()
        .find(|argument| argument.name == "after")
        .map_or("first", |argument| argument.name.as_str())
        .to_owned();
    let subgraphs = [
        schema(
            "stub",
            vec![("Project", project("String!", vec![first(Some("10"))]))],
        ),
        schema("billing", vec![("Project", project("String!", arguments))]),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::ArgumentMismatch,
            &format!("Project.tasks({changed_argument}:)"),
            &["billing", "stub"]
        )]
    );
}

#[test]
fn every_differing_argument_is_reported_at_its_own_coordinate() {
    let subgraphs = [
        schema(
            "stub",
            vec![(
                "Catalog",
                object(vec![field(
                    "projects",
                    "[Project!]!",
                    vec![value("after", "String", None), first(None)],
                )]),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Catalog",
                object(vec![field(
                    "projects",
                    "[Project!]!",
                    vec![first(Some("5")), value("after", "ID", None)],
                )]),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [
            error(
                CompositionCode::ArgumentMismatch,
                "Catalog.projects(after:)",
                &["billing", "stub"]
            ),
            error(
                CompositionCode::ArgumentMismatch,
                "Catalog.projects(first:)",
                &["billing", "stub"]
            ),
        ]
    );
}

#[rstest]
#[case::enum_member_missing(
    with_members(SubgraphTypeKind::Enum, &["OPEN", "CLOSED"]),
    with_members(SubgraphTypeKind::Enum, &["OPEN"])
)]
#[case::enum_member_different(
    with_members(SubgraphTypeKind::Enum, &["OPEN", "CLOSED"]),
    with_members(SubgraphTypeKind::Enum, &["OPEN", "DONE"])
)]
#[case::union_member_different(
    with_members(SubgraphTypeKind::Union, &["Project", "Task"]),
    with_members(SubgraphTypeKind::Union, &["Project", "Role"])
)]
#[case::input_field_missing(
    input(vec![value("name", "String!", None), value("limit", "Int", None)]),
    input(vec![value("name", "String!", None)])
)]
#[case::input_field_type(
    input(vec![value("name", "String!", None)]),
    input(vec![value("name", "String", None)])
)]
#[case::input_field_default(
    input(vec![value("limit", "Int", Some("10"))]),
    input(vec![value("limit", "Int", Some("20"))])
)]
#[case::input_field_name(
    input(vec![value("name", "String!", None)]),
    input(vec![value("title", "String!", None)])
)]
#[case::interface_implements(
    interface(&["Entity"], vec![field("id", "ID!", Vec::new())]),
    interface(&[], vec![field("id", "ID!", Vec::new())])
)]
#[case::interface_field_missing(
    interface(&[], vec![field("id", "ID!", Vec::new()), field("name", "String", Vec::new())]),
    interface(&[], vec![field("id", "ID!", Vec::new())])
)]
fn a_shared_definition_that_differs_is_a_definition_mismatch(
    #[case] stub: SubgraphType,
    #[case] billing: SubgraphType,
) {
    let subgraphs = [
        schema("stub", vec![("Shared", stub)]),
        schema("billing", vec![("Shared", billing)]),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::DefinitionMismatch,
            "Shared",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn a_definition_mismatch_and_a_field_type_mismatch_of_one_interface_are_both_reported() {
    let subgraphs = [
        schema(
            "stub",
            vec![(
                "Node",
                interface(
                    &[],
                    vec![
                        field("id", "ID!", Vec::new()),
                        field("name", "String", Vec::new()),
                    ],
                ),
            )],
        ),
        schema(
            "billing",
            vec![("Node", interface(&[], vec![field("id", "ID", Vec::new())]))],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [
            error(
                CompositionCode::DefinitionMismatch,
                "Node",
                &["billing", "stub"]
            ),
            error(
                CompositionCode::FieldTypeMismatch,
                "Node.id",
                &["billing", "stub"]
            ),
        ]
    );
}

#[test]
fn two_subgraphs_with_the_same_graph_name_are_a_graph_name_conflict() {
    let subgraphs = [
        schema("stub", Vec::new()),
        schema("iam", Vec::new()),
        schema("stub", Vec::new()),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::GraphNameConflict,
            "STUB",
            &["stub", "stub"]
        )]
    );
}

#[test]
fn identical_shared_definitions_in_any_order_compose_without_error() {
    let stub = schema(
        "stub",
        with_referenced(vec![
            ("DateTime", SubgraphType::new(SubgraphTypeKind::Scalar)),
            (
                "Status",
                with_members(SubgraphTypeKind::Enum, &["OPEN", "CLOSED"]),
            ),
            (
                "Owner",
                with_members(SubgraphTypeKind::Union, &["User", "Team"]),
            ),
            (
                "Filter",
                input(vec![
                    value("name", "String!", None),
                    value("limit", "Int", Some("10")),
                ]),
            ),
            (
                "Node",
                interface(
                    &["Entity", "Named"],
                    vec![
                        field("id", "ID!", Vec::new()),
                        field("name", "String", vec![first(Some("1"))]),
                    ],
                ),
            ),
            (
                "Project",
                project(
                    "String!",
                    vec![first(Some("10")), value("after", "ID", None)],
                ),
            ),
        ]),
    );
    let billing = schema(
        "billing",
        with_referenced(vec![
            ("DateTime", SubgraphType::new(SubgraphTypeKind::Scalar)),
            (
                "Status",
                with_members(SubgraphTypeKind::Enum, &["CLOSED", "OPEN"]),
            ),
            (
                "Owner",
                with_members(SubgraphTypeKind::Union, &["Team", "User"]),
            ),
            (
                "Filter",
                input(vec![
                    value("limit", "Int", Some("10")),
                    value("name", "String!", None),
                ]),
            ),
            (
                "Node",
                interface(
                    &["Named", "Entity"],
                    vec![
                        field("name", "String", vec![first(Some("1"))]),
                        field("id", "ID!", Vec::new()),
                    ],
                ),
            ),
            (
                "Project",
                object(vec![
                    field(
                        "tasks",
                        "[Task!]!",
                        vec![value("after", "ID", None), first(Some("10"))],
                    ),
                    field("budget", "Int", Vec::new()),
                ]),
            ),
        ]),
    );
    let iam = schema(
        "iam",
        with_referenced(vec![
            (
                "Node",
                interface(
                    &["Entity", "Named"],
                    vec![
                        field("id", "ID!", Vec::new()),
                        field("name", "String", vec![first(Some("1"))]),
                    ],
                ),
            ),
            (
                "Project",
                SubgraphType {
                    implements: vec!["Node".to_owned()],
                    ..object(vec![field("id", "ID!", Vec::new())])
                },
            ),
        ]),
    );

    let composed = SupergraphComposer::compose(&[stub.clone(), billing.clone(), iam.clone()])
        .expect("identical shared definitions compose");

    assert_eq!(
        composed.subgraphs(),
        [billing.clone(), iam.clone(), stub.clone()]
    );
    assert_eq!(
        SupergraphComposer::compose(&[iam, billing, stub]),
        Ok(composed)
    );
}

#[rstest]
#[case::none(Vec::new())]
#[case::one(vec![schema("stub", with_referenced(vec![("Project", project("String!", Vec::new()))]))])]
fn fewer_than_two_subgraphs_compose_without_error(#[case] subgraphs: Vec<SubgraphSchema>) {
    let composed = SupergraphComposer::compose(&subgraphs).expect("the subgraphs compose");

    assert_eq!(composed.subgraphs(), subgraphs);
}

#[test]
fn the_errors_do_not_depend_on_the_order_of_the_subgraphs() {
    let stub = schema(
        "stub",
        vec![
            ("Status", with_members(SubgraphTypeKind::Enum, &["OPEN"])),
            ("Project", project("String!", vec![first(None)])),
            ("Kind", SubgraphType::new(SubgraphTypeKind::Scalar)),
        ],
    );
    let billing = schema(
        "billing",
        vec![
            ("Status", with_members(SubgraphTypeKind::Enum, &["CLOSED"])),
            ("Project", project("String", vec![first(None)])),
            ("Kind", with_members(SubgraphTypeKind::Enum, &["A"])),
        ],
    );
    let iam = schema(
        "iam",
        vec![("Project", project("String!", vec![first(Some("1"))]))],
    );
    let expected = [
        error(
            CompositionCode::TypeKindMismatch,
            "Kind",
            &["billing", "stub"],
        ),
        error(
            CompositionCode::FieldTypeMismatch,
            "Project.name",
            &["billing", "iam", "stub"],
        ),
        error(
            CompositionCode::ArgumentMismatch,
            "Project.tasks(first:)",
            &["billing", "iam", "stub"],
        ),
        error(
            CompositionCode::DefinitionMismatch,
            "Status",
            &["billing", "stub"],
        ),
    ];

    assert_eq!(
        errors_of(&[stub.clone(), billing.clone(), iam.clone()]),
        expected
    );
    assert_eq!(errors_of(&[iam, stub, billing]), expected);
}

fn owned(field_name: &str, type_ref: &str) -> SubgraphField {
    SubgraphField {
        shareable: false,
        ..field(field_name, type_ref, Vec::new())
    }
}

fn external(field_name: &str, type_ref: &str) -> SubgraphField {
    SubgraphField {
        external: true,
        ..owned(field_name, type_ref)
    }
}

fn key(fields: &str, resolvable: bool) -> EntityKey {
    EntityKey {
        fields: fields.to_owned(),
        resolvable,
    }
}

fn entity(keys: Vec<EntityKey>, fields: Vec<SubgraphField>) -> SubgraphType {
    SubgraphType {
        keys,
        ..object(fields)
    }
}

fn owners_of(composed: &super::ComposedSupergraph, coordinate: &str) -> Vec<SubgraphName> {
    composed
        .owners(coordinate)
        .map(|owners| owners.iter().cloned().collect())
        .unwrap_or_default()
}

#[rstest]
#[case::neither(owned("name", "String"), owned("name", "String"))]
#[case::one_side(field("name", "String", Vec::new()), owned("name", "String"))]
fn a_value_type_field_that_two_subgraphs_resolve_without_shareable_is_invalid_sharing(
    #[case] stub: SubgraphField,
    #[case] billing: SubgraphField,
) {
    let subgraphs = [
        schema("stub", vec![("Money", object(vec![stub]))]),
        schema("billing", vec![("Money", object(vec![billing]))]),
        schema(
            "iam",
            vec![("Money", object(vec![owned("currency", "String")]))],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::InvalidFieldSharing,
            "Money.name",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn a_field_that_three_subgraphs_resolve_names_all_of_them_when_one_is_not_shareable() {
    let shared = || field("amount", "Int", Vec::new());
    let subgraphs = [
        schema("stub", vec![("Money", object(vec![shared()]))]),
        schema("billing", vec![("Money", object(vec![shared()]))]),
        schema("iam", vec![("Money", object(vec![owned("amount", "Int")]))]),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::InvalidFieldSharing,
            "Money.amount",
            &["billing", "iam", "stub"]
        )]
    );
}

#[test]
fn interface_fields_need_no_shareable() {
    let node = || {
        with_fields(
            SubgraphTypeKind::Interface,
            vec![owned("id", "ID!"), owned("name", "String")],
        )
    };
    let subgraphs = [
        schema("stub", vec![("Node", node())]),
        schema("billing", vec![("Node", node())]),
    ];

    let composed = SupergraphComposer::compose(&subgraphs).expect("interfaces compose");

    assert_eq!(
        owners_of(&composed, "Node.name"),
        [name("billing"), name("stub")]
    );
}

#[rstest]
#[case::default_roots("Query", RootTypes::default())]
#[case::renamed_root(
    "RootQuery",
    RootTypes { query: "RootQuery".to_owned(), ..RootTypes::default() }
)]
fn a_root_field_that_two_subgraphs_resolve_without_shareable_is_a_root_field_conflict(
    #[case] billing_query: &str,
    #[case] billing_roots: RootTypes,
) {
    let stub = schema(
        "stub",
        vec![(
            "Query",
            object(vec![
                owned("projects", "[Project!]!"),
                owned("health", "String"),
            ]),
        )],
    );
    let billing = SubgraphSchema {
        roots: billing_roots,
        ..schema(
            "billing",
            vec![(
                billing_query,
                object(vec![
                    owned("projects", "[Project!]!"),
                    owned("invoices", "[Invoice!]!"),
                ]),
            )],
        )
    };

    assert_eq!(
        errors_of(&[stub, billing]),
        [error(
            CompositionCode::RootFieldConflict,
            "Query.projects",
            &["billing", "stub"]
        )]
    );
}

#[rstest]
#[case::mutation("Mutation")]
#[case::subscription("Subscription")]
fn a_mutation_or_subscription_field_of_two_subgraphs_is_a_root_field_conflict(#[case] root: &str) {
    let subgraphs = [
        schema(
            "stub",
            vec![(root, object(vec![owned("touch", "Boolean")]))],
        ),
        schema(
            "billing",
            vec![(root, object(vec![field("touch", "Boolean", Vec::new())]))],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::RootFieldConflict,
            &format!("{root}.touch"),
            &["billing", "stub"]
        )]
    );
}

#[test]
fn a_root_field_shareable_in_every_subgraph_is_still_a_root_field_conflict() {
    let query = || schema_query(vec![field("version", "String!", Vec::new())]);
    let subgraphs = [
        SubgraphSchema {
            name: name("stub"),
            ..query()
        },
        SubgraphSchema {
            name: name("billing"),
            ..query()
        },
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::RootFieldConflict,
            "Query.version",
            &["billing", "stub"]
        )]
    );
}

fn schema_query(fields: Vec<SubgraphField>) -> SubgraphSchema {
    schema("stub", vec![("Query", object(fields))])
}

#[test]
fn the_key_fields_of_an_entity_need_no_shareable_but_its_other_fields_do() {
    let subgraphs = [
        schema(
            "stub",
            vec![(
                "Project",
                entity(
                    vec![key("id organization { id }", true)],
                    vec![
                        owned("id", "ID!"),
                        owned("organization", "Organization!"),
                        owned("name", "String"),
                    ],
                ),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Project",
                entity(
                    vec![key("id organization { id }", true)],
                    vec![
                        owned("id", "ID!"),
                        owned("organization", "Organization!"),
                        owned("name", "String"),
                        owned("budget", "Int"),
                    ],
                ),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::InvalidFieldSharing,
            "Project.name",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn an_entity_with_different_key_field_sets_is_a_key_mismatch_naming_the_keyed_subgraphs() {
    let subgraphs = [
        schema(
            "stub",
            vec![(
                "Project",
                entity(
                    vec![key("id", true)],
                    vec![owned("id", "ID!"), owned("name", "String")],
                ),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Project",
                entity(
                    vec![key("sku", false)],
                    vec![owned("sku", "ID!"), owned("budget", "Int")],
                ),
            )],
        ),
        schema(
            "iam",
            vec![(
                "Project",
                object(vec![owned("id", "ID!"), owned("sku", "ID!")]),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::KeyMismatch,
            "Project",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn two_key_field_sets_in_one_subgraph_are_a_key_mismatch_and_a_repeated_key_is_not() {
    let subgraphs = [schema(
        "stub",
        vec![
            (
                "Project",
                entity(
                    vec![key("id", true), key("sku", true)],
                    vec![owned("id", "ID!"), owned("sku", "ID!")],
                ),
            ),
            (
                "Task",
                entity(
                    vec![key("id", false), key("id", true)],
                    vec![owned("id", "ID!"), owned("title", "String")],
                ),
            ),
        ],
    )];

    assert_eq!(
        errors_of(&subgraphs),
        [error(CompositionCode::KeyMismatch, "Project", &["stub"])]
    );
}

#[test]
fn a_subgraph_that_adds_fields_to_an_entity_without_a_resolvable_key_makes_it_unresolvable() {
    let subgraphs = [
        schema(
            "iam",
            vec![(
                "Role",
                entity(
                    vec![key("id", true)],
                    vec![owned("id", "ID!"), owned("name", "String!")],
                ),
            )],
        ),
        schema(
            "stub",
            vec![(
                "Role",
                entity(
                    vec![key("id", false)],
                    vec![owned("id", "ID!"), owned("level", "Int")],
                ),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Role",
                object(vec![owned("id", "ID!"), owned("cost", "Int")]),
            )],
        ),
        schema(
            "audit",
            vec![(
                "Role",
                entity(vec![key("id", false)], vec![owned("id", "ID!")]),
            )],
        ),
        schema("search", vec![("Role", object(vec![owned("id", "ID!")]))]),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::UnresolvableEntity,
            "Role",
            &["billing", "stub"]
        )]
    );
}

#[test]
fn external_on_a_field_outside_the_keys_of_its_subgraph_is_external_not_key() {
    let subgraphs = [
        schema(
            "iam",
            vec![(
                "Role",
                entity(
                    vec![key("id", true)],
                    vec![owned("id", "ID!"), owned("name", "String!")],
                ),
            )],
        ),
        schema(
            "stub",
            vec![(
                "Role",
                entity(
                    vec![key("id", true)],
                    vec![external("id", "ID!"), external("name", "String!")],
                ),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Invoice",
                object(vec![owned("number", "ID!"), external("total", "Int")]),
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [
            error(
                CompositionCode::ExternalNotKey,
                "Invoice.total",
                &["billing"]
            ),
            error(CompositionCode::ExternalNotKey, "Role.name", &["stub"]),
        ]
    );
}

#[test]
fn a_kind_mismatch_hides_the_sharing_and_key_rules_of_its_type() {
    let subgraphs = [
        schema(
            "stub",
            vec![(
                "Node",
                entity(
                    vec![key("id", false)],
                    vec![owned("id", "ID!"), owned("name", "String")],
                ),
            )],
        ),
        schema(
            "billing",
            vec![(
                "Node",
                SubgraphType {
                    keys: vec![key("sku", true)],
                    ..with_fields(
                        SubgraphTypeKind::Interface,
                        vec![owned("sku", "ID!"), owned("name", "String")],
                    )
                },
            )],
        ),
    ];

    assert_eq!(
        errors_of(&subgraphs),
        [error(
            CompositionCode::TypeKindMismatch,
            "Node",
            &["billing", "stub"]
        )]
    );
}

/// The stub subgraph of `config/federation/stub-subgraph.graphql`.
fn stub_subgraph() -> SubgraphSchema {
    schema(
        "stub",
        vec![
            ("Query", object(vec![owned("projects", "[Project!]!")])),
            (
                "Project",
                entity(
                    vec![key("id", true)],
                    vec![
                        owned("id", "ID!"),
                        owned("name", "String!"),
                        owned("ownerRole", "Role"),
                    ],
                ),
            ),
            (
                "Role",
                entity(vec![key("id", false)], vec![owned("id", "ID!")]),
            ),
        ],
    )
}

fn iam_subgraph() -> SubgraphSchema {
    schema(
        "iam",
        vec![
            ("Query", object(vec![owned("roles", "[Role!]!")])),
            (
                "Role",
                entity(
                    vec![key("id", true)],
                    vec![owned("id", "ID!"), owned("name", "String!")],
                ),
            ),
        ],
    )
}

#[test]
fn the_stub_and_iam_subgraphs_compose_with_an_owner_set_per_coordinate() {
    let composed = SupergraphComposer::compose(&[stub_subgraph(), iam_subgraph()])
        .expect("the stub and IAM subgraphs compose");

    assert_eq!(owners_of(&composed, "Role.name"), [name("iam")]);
    assert_eq!(owners_of(&composed, "Role.id"), [name("iam"), name("stub")]);
    let owners: Vec<(&str, Vec<SubgraphName>)> = composed
        .owners_by_coordinate()
        .iter()
        .map(|(coordinate, owners)| (coordinate.as_str(), owners.iter().cloned().collect()))
        .collect();
    assert_eq!(
        owners,
        [
            ("Project.id", vec![name("stub")]),
            ("Project.name", vec![name("stub")]),
            ("Project.ownerRole", vec![name("stub")]),
            ("Query.projects", vec![name("stub")]),
            ("Query.roles", vec![name("iam")]),
            ("Role.id", vec![name("iam"), name("stub")]),
            ("Role.name", vec![name("iam")]),
        ]
    );
    assert_eq!(composed.owners("Role.level"), None);
    assert_eq!(composed.subgraphs(), [iam_subgraph(), stub_subgraph()]);
    assert_eq!(
        SupergraphComposer::compose(&[iam_subgraph(), stub_subgraph()]),
        Ok(composed)
    );
}

#[test]
fn an_external_key_field_does_not_make_its_subgraph_an_owner() {
    let reviews = schema(
        "reviews",
        vec![(
            "Role",
            entity(
                vec![key("id", true)],
                vec![external("id", "ID!"), owned("rating", "Int")],
            ),
        )],
    );
    let renamed = SubgraphSchema {
        roots: RootTypes {
            query: "RootQuery".to_owned(),
            ..RootTypes::default()
        },
        ..schema(
            "audit",
            vec![("RootQuery", object(vec![owned("audits", "[String!]!")]))],
        )
    };

    let composed = SupergraphComposer::compose(&[iam_subgraph(), reviews, renamed])
        .expect("an external key field composes");

    assert_eq!(owners_of(&composed, "Role.id"), [name("iam")]);
    assert_eq!(owners_of(&composed, "Role.rating"), [name("reviews")]);
    assert_eq!(owners_of(&composed, "Query.audits"), [name("audit")]);
    assert_eq!(composed.owners("RootQuery.audits"), None);
}

fn reserved(coordinate: &str, services: &[&str]) -> CompositionError {
    error(CompositionCode::ReservedName, coordinate, services)
}

#[rstest]
#[case::join_graph("join__Graph", with_members(SubgraphTypeKind::Enum, &["STUB"]))]
#[case::join_field_set("join__FieldSet", SubgraphType::new(SubgraphTypeKind::Scalar))]
#[case::join_object("join__Owner", object(vec![field("id", "ID!", Vec::new())]))]
#[case::link_import("link__Import", SubgraphType::new(SubgraphTypeKind::Scalar))]
#[case::link_purpose("link__Purpose", with_members(SubgraphTypeKind::Enum, &["EXECUTION"]))]
#[case::link_input("link__Filter", input(vec![value("id", "ID", None)]))]
#[case::protocol_any("_Any", SubgraphType::new(SubgraphTypeKind::Scalar))]
#[case::protocol_entity("_Entity", with_members(SubgraphTypeKind::Union, &["Project"]))]
#[case::protocol_service("_Service", object(vec![field("sdl", "String", Vec::new())]))]
fn a_subgraph_type_with_a_reserved_name_is_reserved_name(
    #[case] type_name: &str,
    #[case] definition: SubgraphType,
) {
    let subgraphs = [schema("stub", vec![(type_name, definition)])];

    assert_eq!(errors_of(&subgraphs), [reserved(type_name, &["stub"])]);
}

#[rstest]
#[case::field_type(
    "join__Graph",
    object(vec![field("graph", "[join__Graph!]!", Vec::new())])
)]
#[case::argument_type(
    "link__Import",
    object(vec![field("imports", "String", vec![value("of", "link__Import", None)])])
)]
#[case::input_field_type("join__FieldSet", input(vec![value("keys", "join__FieldSet!", None)]))]
#[case::implemented_interface(
    "link__Purpose",
    SubgraphType { implements: vec!["link__Purpose".to_owned()], ..object(Vec::new()) }
)]
#[case::union_member("_Entity", with_members(SubgraphTypeKind::Union, &["Project", "_Entity"]))]
fn a_reference_to_a_reserved_type_is_reserved_name_at_the_referenced_name(
    #[case] referenced: &str,
    #[case] definition: SubgraphType,
) {
    let subgraphs = [schema("stub", vec![("Holder", definition)])];

    assert_eq!(errors_of(&subgraphs), [reserved(referenced, &["stub"])]);
}

#[rstest]
#[case::capitalised_prefix("Join__Graph")]
#[case::upper_case_prefix("LINK__IMPORT")]
#[case::single_underscore("join_Graph")]
#[case::prefix_inside("myjoin__Graph")]
#[case::lower_case_protocol_type("_any")]
#[case::protocol_type_without_underscore("Service")]
fn names_outside_the_case_sensitive_reserved_namespace_compose(#[case] type_name: &str) {
    let subgraphs = [schema(
        "stub",
        vec![
            (type_name, SubgraphType::new(SubgraphTypeKind::Scalar)),
            (
                "Query",
                object(vec![field("value", &format!("{type_name}!"), Vec::new())]),
            ),
        ],
    )];

    assert!(SupergraphComposer::compose(&subgraphs).is_ok());
}

#[test]
fn reserved_values_of_an_enum_and_protocol_field_names_outside_the_query_root_compose() {
    let subgraphs = [schema(
        "stub",
        vec![
            (
                "Graph",
                with_members(SubgraphTypeKind::Enum, &["join__Graph", "_Any"]),
            ),
            (
                "Project",
                object(vec![
                    owned("_service", "String"),
                    owned("_entities", "[String]"),
                ]),
            ),
        ],
    )];

    assert!(SupergraphComposer::compose(&subgraphs).is_ok());
}

#[rstest]
#[case::default_root("Query", RootTypes::default())]
#[case::renamed_root(
    "RootQuery",
    RootTypes { query: "RootQuery".to_owned(), ..RootTypes::default() }
)]
fn a_protocol_root_field_of_the_query_root_is_reserved_name(
    #[case] query: &str,
    #[case] roots: RootTypes,
) {
    let stub = SubgraphSchema {
        roots,
        ..schema(
            "stub",
            vec![(
                query,
                object(vec![
                    owned("_service", "String"),
                    owned("_entities", "[String]"),
                    owned("projects", "[String!]!"),
                ]),
            )],
        )
    };

    assert_eq!(
        errors_of(&[stub]),
        [
            reserved("Query._entities", &["stub"]),
            reserved("Query._service", &["stub"]),
        ]
    );
}

#[test]
fn a_reserved_name_is_reported_once_naming_every_subgraph_that_uses_it() {
    let stub = schema(
        "stub",
        vec![
            (
                "join__Graph",
                with_members(SubgraphTypeKind::Enum, &["STUB"]),
            ),
            (
                "Query",
                object(vec![
                    owned("graph", "join__Graph"),
                    owned("graphs", "[join__Graph!]"),
                ]),
            ),
        ],
    );
    let billing = schema(
        "billing",
        vec![("Invoice", object(vec![owned("graph", "join__Graph!")]))],
    );

    assert_eq!(
        errors_of(&[stub, billing]),
        [reserved("join__Graph", &["billing", "stub"])]
    );
}

fn undefined(coordinate: &str, services: &[&str]) -> CompositionError {
    error(CompositionCode::UndefinedType, coordinate, services)
}

#[rstest]
#[case::field_type(object(vec![owned("value", "Missing")]))]
#[case::wrapped_field_type(object(vec![owned("value", "[Missing!]!")]))]
#[case::argument_type(object(vec![field("value", "String", vec![value("of", "[Missing!]", None)])]))]
#[case::input_field_type(input(vec![value("of", "Missing!", None)]))]
#[case::implemented_interface(SubgraphType {
    implements: vec!["Missing".to_owned()],
    ..object(Vec::new())
})]
#[case::union_member(with_members(SubgraphTypeKind::Union, &["Missing"]))]
fn a_reference_to_a_type_the_subgraph_does_not_define_is_undefined_type(
    #[case] definition: SubgraphType,
) {
    let subgraphs = [schema("stub", vec![("Holder", definition)])];

    assert_eq!(all_errors_of(&subgraphs), [undefined("Missing", &["stub"])]);
}

#[test]
fn a_type_that_only_another_subgraph_defines_is_undefined_in_the_referencing_subgraph() {
    let stub = schema(
        "stub",
        vec![("Holder", object(vec![field("of", "Task", Vec::new())]))],
    );
    let billing = schema(
        "billing",
        vec![
            ("Holder", object(vec![field("of", "Task", Vec::new())])),
            ("Task", object(vec![owned("id", "ID!")])),
        ],
    );
    let audit = schema("audit", vec![("Other", object(vec![owned("of", "Task")]))]);

    assert_eq!(
        all_errors_of(&[stub, billing, audit]),
        [undefined("Task", &["audit", "stub"])]
    );
}

#[test]
fn every_undefined_type_is_reported_once_at_its_own_name() {
    let subgraphs = [schema(
        "stub",
        vec![(
            "Holder",
            object(vec![
                owned("a", "Zeta"),
                owned("b", "Alpha"),
                owned("c", "Zeta"),
            ]),
        )],
    )];

    assert_eq!(
        all_errors_of(&subgraphs),
        [undefined("Alpha", &["stub"]), undefined("Zeta", &["stub"])]
    );
}

#[test]
fn defined_types_and_the_built_in_scalars_are_no_undefined_type() {
    let subgraphs = [schema(
        "stub",
        vec![
            ("Level", with_members(SubgraphTypeKind::Enum, &["LOW"])),
            ("Date", SubgraphType::new(SubgraphTypeKind::Scalar)),
            ("Node", interface(&[], vec![owned("id", "ID!")])),
            (
                "Holder",
                SubgraphType {
                    implements: vec!["Node".to_owned()],
                    ..object(vec![
                        owned("id", "ID!"),
                        owned("count", "Int"),
                        owned("ratio", "Float"),
                        owned("label", "String"),
                        owned("flag", "Boolean"),
                        owned("level", "[Level!]"),
                        field("since", "Date", vec![value("filter", "Filter", None)]),
                    ])
                },
            ),
            ("Filter", input(vec![value("level", "Level", None)])),
            ("Either", with_members(SubgraphTypeKind::Union, &["Holder"])),
        ],
    )];

    assert!(SupergraphComposer::compose(&subgraphs).is_ok());
}

#[test]
fn a_reference_to_the_skipped_field_set_scalar_is_reserved_name_and_no_undefined_type() {
    let subgraphs = [schema(
        "stub",
        vec![("Holder", object(vec![owned("x", "FieldSet")]))],
    )];

    assert_eq!(all_errors_of(&subgraphs), [reserved("FieldSet", &["stub"])]);
}

#[test]
fn a_reference_to_a_missing_type_with_the_federation_prefix_is_undefined_type() {
    let subgraphs = [schema(
        "stub",
        vec![("Holder", object(vec![owned("x", "federation__Scope")]))],
    )];

    assert_eq!(
        all_errors_of(&subgraphs),
        [undefined("federation__Scope", &["stub"])]
    );
}

#[test]
fn the_first_of_two_arguments_with_one_name_is_the_one_that_is_compared() {
    let first = schema(
        "stub",
        vec![(
            "Holder",
            object(vec![field(
                "items",
                "String",
                vec![value("first", "Int", None), value("first", "String", None)],
            )]),
        )],
    );
    let second = schema(
        "billing",
        vec![(
            "Holder",
            object(vec![field(
                "items",
                "String",
                vec![value("first", "Int", None)],
            )]),
        )],
    );

    assert!(SupergraphComposer::compose(&[first, second]).is_ok());
}
