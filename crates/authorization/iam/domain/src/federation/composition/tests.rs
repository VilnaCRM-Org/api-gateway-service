use std::collections::BTreeMap;

use rstest::rstest;

use super::{CompositionCode, CompositionError, CompositionErrors, SupergraphComposer};
use crate::federation::subgraph::{
    RootTypes, SubgraphField, SubgraphInputValue, SubgraphName, SubgraphSchema, SubgraphType,
    SubgraphTypeKind,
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

fn field(field_name: &str, type_ref: &str, arguments: Vec<SubgraphInputValue>) -> SubgraphField {
    SubgraphField {
        name: field_name.to_owned(),
        type_ref: type_ref.to_owned(),
        arguments,
        shareable: false,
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

fn errors_of(subgraphs: &[SubgraphSchema]) -> Vec<CompositionError> {
    SupergraphComposer::compose(subgraphs)
        .unwrap_err()
        .errors()
        .to_vec()
}

fn error(code: CompositionCode, coordinate: &str, services: &[&str]) -> CompositionError {
    CompositionError::new(
        code,
        coordinate.to_owned(),
        services.iter().map(|&service| name(service)).collect(),
    )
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
#[case::graph_name_conflict(CompositionCode::GraphNameConflict, "GRAPH_NAME_CONFLICT")]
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
#[case::graph_name_conflict(
    CompositionCode::GraphNameConflict,
    "STUB",
    "The subgraphs billing, stub have the same graph name STUB."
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
                "Query",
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
                "Query",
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
                "Query.projects(after:)",
                &["billing", "stub"]
            ),
            error(
                CompositionCode::ArgumentMismatch,
                "Query.projects(first:)",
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
        vec![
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
        ],
    );
    let billing = schema(
        "billing",
        vec![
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
        ],
    );
    let iam = schema(
        "iam",
        vec![(
            "Project",
            SubgraphType {
                implements: vec!["Node".to_owned()],
                ..object(vec![field("id", "ID!", Vec::new())])
            },
        )],
    );

    assert_eq!(
        SupergraphComposer::compose(&[stub.clone(), billing.clone(), iam.clone()]),
        Ok(())
    );
    assert_eq!(SupergraphComposer::compose(&[iam, billing, stub]), Ok(()));
}

#[rstest]
#[case::none(Vec::new())]
#[case::one(vec![schema("stub", vec![("Project", project("String!", Vec::new()))])])]
fn fewer_than_two_subgraphs_compose_without_error(#[case] subgraphs: Vec<SubgraphSchema>) {
    assert_eq!(SupergraphComposer::compose(&subgraphs), Ok(()));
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
