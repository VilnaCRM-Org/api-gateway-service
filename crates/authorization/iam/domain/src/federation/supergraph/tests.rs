use std::collections::{BTreeMap, BTreeSet};

use rstest::rstest;

use super::fields::quoted;
use super::{MAX_SUPERGRAPH_BYTES, Supergraph, SupergraphPrintError};
use crate::federation::composition::{
    ComposedSupergraph, CompositionCode, CompositionError, CompositionErrors, SupergraphComposer,
};
use crate::federation::subgraph::{
    EntityKey, RootTypes, SubgraphField, SubgraphInputValue, SubgraphName, SubgraphSchema,
    SubgraphType, SubgraphTypeKind,
};
use crate::value_object::service_name::ServiceName;

/// The supergraph of the stub subgraph of `config/federation/stub-subgraph.graphql` and the IAM
/// subgraph below.
const STUB_AND_IAM: &str = include_str!("fixtures/stub-and-iam.graphql.txt");

/// The supergraph of the billing and stub subgraphs below, with a type of every kind.
const EVERY_KIND: &str = include_str!("fixtures/every-kind.graphql.txt");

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
            .collect(),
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

fn owned(field_name: &str, type_ref: &str) -> SubgraphField {
    field(field_name, type_ref, Vec::new())
}

fn value(value_name: &str, type_ref: &str, default_value: Option<&str>) -> SubgraphInputValue {
    SubgraphInputValue {
        name: value_name.to_owned(),
        type_ref: type_ref.to_owned(),
        default_value: default_value.map(str::to_owned),
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|&item| item.to_owned()).collect()
}

fn object(fields: Vec<SubgraphField>) -> SubgraphType {
    SubgraphType {
        fields,
        ..SubgraphType::new(SubgraphTypeKind::Object)
    }
}

fn entity(fields_of_key: &str, resolvable: bool, fields: Vec<SubgraphField>) -> SubgraphType {
    SubgraphType {
        keys: vec![EntityKey {
            fields: fields_of_key.to_owned(),
            resolvable,
        }],
        ..object(fields)
    }
}

fn with_members(kind: SubgraphTypeKind, members: &[&str]) -> SubgraphType {
    SubgraphType {
        members: strings(members),
        ..SubgraphType::new(kind)
    }
}

fn input(input_fields: Vec<SubgraphInputValue>) -> SubgraphType {
    SubgraphType {
        input_fields,
        ..SubgraphType::new(SubgraphTypeKind::InputObject)
    }
}

fn node() -> SubgraphType {
    SubgraphType {
        fields: vec![owned("id", "ID!")],
        ..SubgraphType::new(SubgraphTypeKind::Interface)
    }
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
                    "id",
                    true,
                    vec![
                        owned("id", "ID!"),
                        owned("name", "String!"),
                        owned("ownerRole", "Role"),
                    ],
                ),
            ),
            ("Role", entity("id", false, vec![owned("id", "ID!")])),
        ],
    )
}

/// A representative IAM subgraph: the entity `Role` that it resolves.
fn iam_subgraph() -> SubgraphSchema {
    schema(
        "iam",
        vec![
            ("Query", object(vec![owned("roles", "[Role!]!")])),
            (
                "Role",
                entity(
                    "id",
                    true,
                    vec![owned("id", "ID!"), owned("name", "String!")],
                ),
            ),
        ],
    )
}

/// A billing subgraph with a renamed query root, a mutation, a scalar, an enum, a union, an
/// input, an interface, an entity of its own and an `@external` key field of the stub's entity.
fn billing_subgraph() -> SubgraphSchema {
    SubgraphSchema {
        roots: RootTypes {
            query: "BillingQuery".to_owned(),
            ..RootTypes::default()
        },
        ..schema(
            "billing",
            vec![
                (
                    "BillingQuery",
                    object(vec![field(
                        "invoices",
                        "[Invoice!]!",
                        vec![
                            value("first", "Int", Some("10")),
                            value("after", "ID", None),
                        ],
                    )]),
                ),
                (
                    "Mutation",
                    object(vec![field(
                        "pay",
                        "Boolean",
                        vec![value("id", "ID!", None)],
                    )]),
                ),
                ("DateTime", SubgraphType::new(SubgraphTypeKind::Scalar)),
                (
                    "Status",
                    with_members(SubgraphTypeKind::Enum, &["OPEN", "CLOSED"]),
                ),
                (
                    "Owner",
                    with_members(SubgraphTypeKind::Union, &["User", "Team"]),
                ),
                ("Team", entity("id", true, vec![owned("id", "ID!")])),
                ("User", entity("id", true, vec![owned("id", "ID!")])),
                (
                    "Filter",
                    input(vec![
                        value("name", "String!", None),
                        value("limit", "Int", Some("10")),
                    ]),
                ),
                ("Node", node()),
                (
                    "Invoice",
                    SubgraphType {
                        implements: strings(&["Node"]),
                        ..entity("id", true, vec![owned("total", "Int"), owned("id", "ID!")])
                    },
                ),
                (
                    "Project",
                    entity(
                        "id",
                        true,
                        vec![
                            SubgraphField {
                                external: true,
                                ..owned("id", "ID!")
                            },
                            owned("budget", "Int"),
                        ],
                    ),
                ),
            ],
        )
    }
}

/// A stub subgraph that shares the billing subgraph's definitions and adds a subscription.
fn shared_stub_subgraph() -> SubgraphSchema {
    schema(
        "stub",
        vec![
            ("Query", object(vec![owned("projects", "[Project!]!")])),
            (
                "Subscription",
                object(vec![owned("projectChanged", "Project")]),
            ),
            ("DateTime", SubgraphType::new(SubgraphTypeKind::Scalar)),
            (
                "Status",
                with_members(SubgraphTypeKind::Enum, &["CLOSED", "OPEN"]),
            ),
            (
                "Owner",
                with_members(SubgraphTypeKind::Union, &["Team", "User"]),
            ),
            ("Team", entity("id", true, vec![owned("id", "ID!")])),
            ("User", entity("id", true, vec![owned("id", "ID!")])),
            (
                "Filter",
                input(vec![
                    value("limit", "Int", Some("10")),
                    value("name", "String!", None),
                ]),
            ),
            ("Node", node()),
            (
                "Project",
                SubgraphType {
                    implements: strings(&["Node"]),
                    ..entity(
                        "id",
                        true,
                        vec![owned("name", "String!"), owned("id", "ID!")],
                    )
                },
            ),
        ],
    )
}

fn routing_urls() -> BTreeMap<SubgraphName, String> {
    [
        ("iam", "http://app:8080/graphql"),
        ("stub", "http://federation-stub:8080/graphql"),
        ("billing", "http://billing:8080/graphql"),
    ]
    .into_iter()
    .map(|(service, url)| (name(service), url.to_owned()))
    .collect()
}

fn compose(subgraphs: &[SubgraphSchema]) -> ComposedSupergraph {
    SupergraphComposer::compose(subgraphs).expect("the subgraphs compose")
}

fn print(subgraphs: &[SubgraphSchema]) -> Supergraph {
    Supergraph::print(&compose(subgraphs), &routing_urls()).expect("the supergraph prints")
}

#[test]
fn the_stub_and_iam_supergraph_equals_the_golden_fixture() {
    let supergraph = print(&[stub_subgraph(), iam_subgraph()]);

    assert_eq!(supergraph.sdl(), STUB_AND_IAM);
}

#[test]
fn the_stub_and_iam_supergraph_names_both_graphs_and_joins_partial_ownership() {
    let sdl = print(&[stub_subgraph(), iam_subgraph()]).sdl().to_owned();

    assert!(sdl.contains(r#"IAM @join__graph(name: "iam", url: "http://app:8080/graphql")"#));
    assert!(sdl.contains(
        r#"STUB @join__graph(name: "stub", url: "http://federation-stub:8080/graphql")"#
    ));
    assert!(sdl.contains(
        r#"type Role @join__type(graph: IAM, key: "id") @join__type(graph: STUB, key: "id", resolvable: false) {"#
    ));
    assert!(sdl.contains("  name: String! @join__field(graph: IAM)\n"));
    assert!(sdl.contains("  id: ID!\n  name"));
}

#[test]
fn a_supergraph_with_every_kind_of_type_equals_its_golden_fixture() {
    let supergraph = print(&[shared_stub_subgraph(), billing_subgraph()]);

    assert_eq!(supergraph.sdl(), EVERY_KIND);
}

#[rstest]
#[case::stub_then_iam(vec![stub_subgraph(), iam_subgraph()], STUB_AND_IAM)]
#[case::iam_then_stub(vec![iam_subgraph(), stub_subgraph()], STUB_AND_IAM)]
#[case::stub_then_billing(vec![shared_stub_subgraph(), billing_subgraph()], EVERY_KIND)]
#[case::billing_then_stub(vec![billing_subgraph(), shared_stub_subgraph()], EVERY_KIND)]
fn the_text_is_byte_identical_whatever_the_order_of_the_subgraphs(
    #[case] subgraphs: Vec<SubgraphSchema>,
    #[case] expected: &str,
) {
    assert_eq!(print(&subgraphs).sdl().as_bytes(), expected.as_bytes());
}

#[test]
fn graphs_and_contributors_are_sorted_by_graph_value_not_by_service_name() {
    // `ab-c` sorts before `abc` by name, but its graph value `AB_C` sorts after `ABC`.
    let dashed = schema("ab-c", vec![("Query", object(vec![owned("one", "Int")]))]);
    let plain = schema("abc", vec![("Query", object(vec![owned("two", "Int")]))]);
    let urls: BTreeMap<SubgraphName, String> = [
        (name("ab-c"), "http://ab-c/graphql".to_owned()),
        (name("abc"), "http://abc/graphql".to_owned()),
    ]
    .into_iter()
    .collect();

    let supergraph = Supergraph::print(&compose(&[dashed, plain]), &urls).unwrap();

    assert!(supergraph.sdl().contains(
        "enum join__Graph {\n  ABC @join__graph(name: \"abc\", url: \"http://abc/graphql\")\n  \
         AB_C @join__graph(name: \"ab-c\", url: \"http://ab-c/graphql\")\n}"
    ));
    assert!(supergraph.sdl().contains(
        "type Query @join__type(graph: ABC) @join__type(graph: AB_C) {\n  \
         one: Int @join__field(graph: AB_C)\n  two: Int @join__field(graph: ABC)\n}"
    ));
}

#[test]
fn a_supergraph_without_root_types_has_an_empty_schema_definition() {
    let account = schema(
        "accounts",
        vec![(
            "Account",
            entity(
                "organization { id } number",
                true,
                vec![owned("number", "Int!")],
            ),
        )],
    );
    let urls = BTreeMap::from([(name("accounts"), "http://a".to_owned())]);

    let supergraph = Supergraph::print(&compose(&[account]), &urls).unwrap();

    assert!(supergraph.sdl().starts_with(
        "schema\n  @link(url: \"https://specs.apollo.dev/link/v1.0\")\n  \
         @link(url: \"https://specs.apollo.dev/join/v0.3\", for: EXECUTION)\n{\n}\n\ndirective"
    ));
    assert!(supergraph.sdl().ends_with(
        "}\n\ntype Account @join__type(graph: ACCOUNTS, key: \"organization { id } number\") \
         {\n  number: Int!\n}\n"
    ));
}

#[test]
fn the_supergraph_keeps_the_owners_of_every_coordinate() {
    let composed = compose(&[stub_subgraph(), iam_subgraph()]);

    let supergraph = Supergraph::print(&composed, &routing_urls()).unwrap();

    assert_eq!(
        supergraph.owners_by_coordinate(),
        composed.owners_by_coordinate()
    );
    assert_eq!(
        supergraph.owners("Role.id"),
        Some(
            &[name("iam"), name("stub")]
                .into_iter()
                .collect::<BTreeSet<_>>()
        )
    );
    assert_eq!(supergraph.owners("Role.level"), None);
}

#[test]
fn a_subgraph_without_a_routing_url_is_refused_by_name() {
    let mut urls = routing_urls();
    urls.remove(&name("iam"));
    urls.remove(&name("stub"));

    let error = Supergraph::print(&compose(&[stub_subgraph(), iam_subgraph()]), &urls).unwrap_err();

    assert_eq!(error, SupergraphPrintError::MissingRoutingUrl(name("iam")));
    assert_eq!(error.to_string(), "The subgraph iam has no routing URL.");
}

/// A single subgraph whose query field name is `length` bytes long.
fn sized(length: usize) -> ComposedSupergraph {
    compose(&[schema(
        "stub",
        vec![("Query", object(vec![owned(&"a".repeat(length), "Int")]))],
    )])
}

#[test]
fn a_supergraph_of_at_most_8_mib_prints_and_a_larger_one_is_supergraph_too_large() {
    let urls = routing_urls();
    let base = Supergraph::print(&sized(1), &urls).unwrap().sdl().len();
    let at_limit = MAX_SUPERGRAPH_BYTES - base + 1;

    let printed = Supergraph::print(&sized(at_limit), &urls).unwrap();
    let refused = Supergraph::print(&sized(at_limit + 1), &urls).unwrap_err();

    assert_eq!(MAX_SUPERGRAPH_BYTES, 8_388_608);
    assert_eq!(printed.sdl().len(), MAX_SUPERGRAPH_BYTES);
    let expected = CompositionErrors::new(vec![CompositionError::new(
        CompositionCode::SupergraphTooLarge,
        "supergraph".to_owned(),
        vec![name("stub")],
    )]);
    assert_eq!(refused, SupergraphPrintError::TooLarge(expected.clone()));
    assert_eq!(refused.to_string(), expected.to_string());
    assert_eq!(expected.errors()[0].code().as_str(), "SUPERGRAPH_TOO_LARGE");
}

#[rstest]
#[case::plain("http://stub/graphql", r#""http://stub/graphql""#)]
#[case::quote(r#"a"b"#, r#""a\"b""#)]
#[case::backslash(r"a\b", r#""a\\b""#)]
#[case::backslash_then_quote(r#"\""#, r#""\\\"""#)]
fn a_string_is_quoted_with_quotes_and_backslashes_escaped(
    #[case] text: &str,
    #[case] expected: &str,
) {
    assert_eq!(quoted(text), expected);
}

#[rstest]
#[case::join_graph("enum join__Graph {")]
#[case::join_field_set("scalar join__FieldSet")]
#[case::link_import("scalar link__Import")]
#[case::link_purpose("enum link__Purpose {")]
fn the_printer_defines_each_reserved_type_once(#[case] definition: &str) {
    let sdl = print(&[shared_stub_subgraph(), billing_subgraph()])
        .sdl()
        .to_owned();

    assert_eq!(sdl.matches(definition).count(), 1);
}

#[test]
fn a_subgraph_that_redefines_a_reserved_type_never_reaches_the_printer() {
    let hostile = schema(
        "billing",
        vec![(
            "join__Graph",
            with_members(SubgraphTypeKind::Enum, &["BILLING", "EVIL"]),
        )],
    );

    let errors = SupergraphComposer::compose(&[stub_subgraph(), hostile])
        .expect_err("a reserved name does not compose");

    assert_eq!(
        errors.errors(),
        [CompositionError::new(
            CompositionCode::ReservedName,
            "join__Graph".to_owned(),
            vec![name("billing")],
        )]
    );
}
