use std::collections::BTreeMap;

use iam_domain::{
    CompositionCode, EntityKey, GraphQlSpec, InvalidSpec, InvalidSubgraph, RootTypes, ServiceName,
    SpecPosition, SubgraphField, SubgraphInputValue, SubgraphName, SubgraphSchema,
    SubgraphSchemaParser as _, SubgraphType, SubgraphTypeKind, SupergraphComposer,
};
use rstest::rstest;

use super::AsyncGraphQlSubgraphParser;

const LINK: &str = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.3", import: ["@key", "@shareable", "@external"])"#;

fn stub() -> SubgraphName {
    SubgraphName::new(ServiceName::new("stub").unwrap())
}

fn parse(sdl: &str) -> Result<SubgraphSchema, InvalidSubgraph> {
    AsyncGraphQlSubgraphParser.parse(stub(), sdl)
}

fn linked(body: &str) -> String {
    format!("{LINK}\n{body}")
}

fn field(name: &str, type_ref: &str) -> SubgraphField {
    SubgraphField {
        name: name.to_owned(),
        type_ref: type_ref.to_owned(),
        arguments: Vec::new(),
        shareable: false,
        external: false,
    }
}

fn input(name: &str, type_ref: &str, default_value: Option<&str>) -> SubgraphInputValue {
    SubgraphInputValue {
        name: name.to_owned(),
        type_ref: type_ref.to_owned(),
        default_value: default_value.map(str::to_owned),
    }
}

fn key(fields: &str, resolvable: bool) -> EntityKey {
    EntityKey {
        fields: fields.to_owned(),
        resolvable,
    }
}

fn names(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn type_names(schema: &SubgraphSchema) -> Vec<&str> {
    schema.types.keys().map(String::as_str).collect()
}

fn malformed(message: &str, line: u32, column: u32) -> InvalidSubgraph {
    InvalidSubgraph::Spec(InvalidSpec::Malformed {
        message: message.to_owned(),
        position: SpecPosition::LineColumn { line, column },
    })
}

fn unsupported(coordinate: &str, directive: &str) -> InvalidSubgraph {
    InvalidSubgraph::UnsupportedDirective {
        subgraph: stub(),
        coordinate: coordinate.to_owned(),
        directive: directive.to_owned(),
    }
}

#[test]
fn an_entity_of_a_federation_v2_subgraph_holds_its_fields_and_its_resolvable_key() {
    let schema = parse(&linked(
        r#"type Project @key(fields: "id") { id: ID! name: String! }"#,
    ))
    .unwrap();

    let mut project = SubgraphType::new(SubgraphTypeKind::Object);
    project.fields = vec![field("id", "ID!"), field("name", "String!")];
    project.keys = vec![key("id", true)];
    assert_eq!(
        schema,
        SubgraphSchema {
            name: stub(),
            roots: RootTypes::default(),
            types: BTreeMap::from([("Project".to_owned(), project)]),
        }
    );
}

#[test]
fn the_async_graphql_export_with_its_fixed_import_list_is_accepted() {
    let sdl = "type Account @key(fields: \"id\", resolvable: false) {\n\tid: ID!\n}\n\n\
        type Query {\n\tservice(id: ID!): Service!\n\towner: Account!\n}\n\n\
        type Service @key(fields: \"id\") @shareable {\n\tid: ID!\n\tname: String!\n}\n\n\
        extend schema @link(\n\turl: \"https://specs.apollo.dev/federation/v2.5\",\n\t\
        import: [\"@key\", \"@tag\", \"@shareable\", \"@inaccessible\", \"@override\", \"@external\", \
        \"@provides\", \"@requires\", \"@composeDirective\", \"@interfaceObject\", \"@requiresScopes\"]\n)\n";

    let schema = parse(sdl).unwrap();

    assert_eq!(type_names(&schema), ["Account", "Query", "Service"]);
    assert_eq!(schema.types["Account"].keys, [key("id", false)]);
    let service = &schema.types["Service"];
    assert_eq!(service.keys, [key("id", true)]);
    assert!(service.fields.iter().all(|field| field.shareable));
    let query = &schema.types["Query"];
    assert_eq!(query.fields[0].arguments, [input("id", "ID!", None)]);
    assert!(query.fields.iter().all(|field| !field.shareable));
}

#[rstest]
#[case::no_link("type Query { a: Int }")]
#[case::federation_one(
    r#"extend schema @link(url: "https://specs.apollo.dev/federation/v1.0") type Query { a: Int }"#
)]
#[case::no_minor(
    r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.") type Query { a: Int }"#
)]
#[case::named_minor(
    r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.x") type Query { a: Int }"#
)]
#[case::other_specification(
    r#"extend schema @link(url: "https://specs.apollo.dev/link/v1.0") type Query { a: Int }"#
)]
#[case::url_not_a_string("extend schema @link(url: 2) type Query { a: Int }")]
#[case::link_without_url("extend schema @link type Query { a: Int }")]
#[case::other_directive(
    r#"extend schema @other(url: "https://specs.apollo.dev/federation/v2.3") type Query { a: Int }"#
)]
fn a_schema_without_the_federation_v2_link_is_not_federation_v2(#[case] sdl: &str) {
    let error = parse(sdl).unwrap_err();

    assert_eq!(error, InvalidSubgraph::NotFederationV2 { subgraph: stub() });
    assert_eq!(error.code(), Some("NOT_FEDERATION_V2"));
}

#[test]
fn any_federation_v2_minor_version_links_the_specification() {
    let sdl = r#"schema @link(url: "https://specs.apollo.dev/federation/v2.10") { query: Query }
        type Query { a: Int }"#;

    assert_eq!(type_names(&parse(sdl).unwrap()), ["Query"]);
}

#[rstest]
#[case::requires_on_a_field(
    r#"type Project @key(fields: "id") { id: ID! name: String! @requires(fields: "id") }"#,
    "Project.name",
    "requires"
)]
#[case::override_on_a_field(r#"type Query { a: Int @override(from: "x") }"#, "Query.a", "override")]
#[case::tag_on_a_type(r#"type Project @tag(name: "x") { id: ID! }"#, "Project", "tag")]
#[case::inaccessible_on_an_argument(
    "type Query { project(id: ID! @inaccessible): Int }",
    "Query.project(id:)",
    "inaccessible"
)]
#[case::inaccessible_on_an_enum_value(
    "enum Status { ACTIVE @inaccessible }",
    "Status.ACTIVE",
    "inaccessible"
)]
#[case::tag_on_an_input_field(
    r#"input ProjectInput { name: String @tag(name: "x") }"#,
    "ProjectInput.name",
    "tag"
)]
#[case::interface_object("type Node @interfaceObject { id: ID! }", "Node", "interfaceObject")]
#[case::compose_directive_on_the_schema(
    r#"extend schema @composeDirective(name: "@custom")"#,
    "schema",
    "composeDirective"
)]
#[case::namespaced_without_import(
    r#"type Query { a: Int @federation__provides(fields: "id") }"#,
    "Query.a",
    "provides"
)]
fn a_federation_directive_outside_the_subset_is_refused_where_it_is_used(
    #[case] body: &str,
    #[case] coordinate: &str,
    #[case] directive: &str,
) {
    let error = parse(&linked(body)).unwrap_err();

    assert_eq!(error, unsupported(coordinate, directive));
    assert_eq!(error.code(), Some("UNSUPPORTED_DIRECTIVE"));
}

#[test]
fn a_renamed_import_is_refused_under_its_federation_name() {
    let sdl = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.3",
            import: ["@key", {name: "@requires", as: "@needs"}, {name: "@shareable"},
                {name: 3, as: "@other"}, "FieldSet", 3])
        type Query { a: Int @needs(fields: "id") }"#;

    assert_eq!(parse(sdl).unwrap_err(), unsupported("Query.a", "requires"));
}

#[test]
fn a_renamed_namespace_is_resolved_through_its_prefix() {
    let sdl = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.3", as: "fed")
        type Query { a: Int @federation__provides(fields: "id") b: Int @fed__provides(fields: "id") }"#;

    assert_eq!(parse(sdl).unwrap_err(), unsupported("Query.b", "provides"));
}

#[test]
fn renamed_and_namespaced_supported_directives_keep_their_meaning() {
    let sdl = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.3",
            import: [{name: "@key", as: "@primaryKey"}])
        type Project @primaryKey(fields: "id") @federation__key(fields: "sku") {
          id: ID!
          sku: ID! @federation__shareable
          name: String @federation__external
        }"#;

    let project = &parse(sdl).unwrap().types["Project"];

    assert_eq!(project.keys, [key("id", true), key("sku", true)]);
    let marks: Vec<(bool, bool)> = project
        .fields
        .iter()
        .map(|field| (field.shareable, field.external))
        .collect();
    assert_eq!(marks, [(false, false), (true, false), (false, true)]);
}

#[test]
fn imported_unsupported_directives_and_other_directives_are_no_fault_when_unused() {
    let sdl = r#"extend schema @link(url: "https://specs.apollo.dev/federation/v2.3",
            import: ["@key", "@requires", "@override", "@tag"])
            @link(url: "https://specs.apollo.dev/link/v1.0")
        directive @iamSensitive on FIELD_DEFINITION
        directive @requires(fields: String!) on FIELD_DEFINITION
        type Query { a: Int @deprecated(reason: "old") @iamSensitive }"#;

    let schema = parse(sdl).unwrap();

    assert_eq!(schema.types["Query"].fields, [field("a", "Int")]);
}

#[test]
fn every_kind_of_definition_keeps_its_members_fields_arguments_and_defaults() {
    let schema = parse(&linked(
        r#"
        interface Node { id: ID! }
        interface Named implements Node { id: ID! name: String }
        type Project implements Node & Named {
          id: ID!
          name: String
          tasks(first: Int = 10, status: [Status!]): [Task!]!
        }
        type Task { id: ID! }
        union Item = Project | Task
        enum Status { OPEN DONE }
        input ProjectInput { name: String! = "new" tags: [String] }
        scalar Date
        "#,
    ))
    .unwrap();

    assert_eq!(
        type_names(&schema),
        [
            "Date",
            "Item",
            "Named",
            "Node",
            "Project",
            "ProjectInput",
            "Status",
            "Task"
        ]
    );
    let kinds: Vec<SubgraphTypeKind> = schema.types.values().map(|value| value.kind).collect();
    assert_eq!(
        kinds,
        [
            SubgraphTypeKind::Scalar,
            SubgraphTypeKind::Union,
            SubgraphTypeKind::Interface,
            SubgraphTypeKind::Interface,
            SubgraphTypeKind::Object,
            SubgraphTypeKind::InputObject,
            SubgraphTypeKind::Enum,
            SubgraphTypeKind::Object,
        ]
    );
    assert_eq!(schema.types["Named"].implements, names(&["Node"]));
    assert_eq!(
        schema.types["Named"].fields,
        [field("id", "ID!"), field("name", "String")]
    );
    let project = &schema.types["Project"];
    assert_eq!(project.implements, names(&["Node", "Named"]));
    let mut tasks = field("tasks", "[Task!]!");
    tasks.arguments = vec![
        input("first", "Int", Some("10")),
        input("status", "[Status!]", None),
    ];
    assert_eq!(
        project.fields,
        [field("id", "ID!"), field("name", "String"), tasks]
    );
    assert_eq!(schema.types["Item"].members, names(&["Project", "Task"]));
    assert_eq!(schema.types["Status"].members, names(&["OPEN", "DONE"]));
    assert_eq!(
        schema.types["ProjectInput"].input_fields,
        [
            input("name", "String!", Some("\"new\"")),
            input("tags", "[String]", None)
        ]
    );
    assert_eq!(
        schema.types["Date"],
        SubgraphType::new(SubgraphTypeKind::Scalar)
    );
}

#[test]
fn type_level_shareable_and_external_mark_every_field_of_that_definition_only() {
    let schema = parse(&linked(
        r#"
        type Project @key(fields: "id") @shareable { id: ID! }
        extend type Project { name: String }
        type Role @key(fields: "id") @external { id: ID! }
        "#,
    ))
    .unwrap();

    let project: Vec<(bool, bool)> = schema.types["Project"]
        .fields
        .iter()
        .map(|field| (field.shareable, field.external))
        .collect();
    assert_eq!(project, [(true, false), (false, false)]);
    let role = &schema.types["Role"].fields[0];
    assert_eq!((role.shareable, role.external), (false, true));
}

#[test]
fn extensions_merge_into_the_type_they_extend() {
    let schema = parse(&linked(
        r#"
        extend type Project implements Node @key(fields: "sku") { sku: ID! }
        type Project implements Named @key(fields: "id") { id: ID! }
        enum Status { OPEN }
        extend enum Status { DONE }
        union Item = Project
        extend union Item = Task
        input Filter { a: Int }
        extend input Filter { b: Int }
        "#,
    ))
    .unwrap();

    let project = &schema.types["Project"];
    assert_eq!(project.fields, [field("sku", "ID!"), field("id", "ID!")]);
    assert_eq!(project.keys, [key("sku", true), key("id", true)]);
    assert_eq!(project.implements, names(&["Node", "Named"]));
    assert_eq!(schema.types["Status"].members, names(&["OPEN", "DONE"]));
    assert_eq!(schema.types["Item"].members, names(&["Project", "Task"]));
    assert_eq!(
        schema.types["Filter"].input_fields,
        [input("a", "Int", None), input("b", "Int", None)]
    );
}

#[test]
fn a_type_defined_with_two_kinds_is_malformed_at_the_second_definition() {
    let error = parse(&linked(
        "type Status { a: Int }\nextend enum Status { DONE }",
    ))
    .unwrap_err();

    assert_eq!(
        error,
        malformed("The type Status is defined with two kinds.", 3, 1)
    );
}

#[test]
fn the_federation_built_ins_are_left_out_of_the_model() {
    let schema = parse(&linked(
        "
        scalar _Any
        scalar FieldSet
        scalar link__Import
        enum link__Purpose { SECURITY EXECUTION }
        scalar federation__FieldSet
        union _Entity = Project
        type _Service { sdl: String }
        type Query { _service: _Service! _entities(representations: [_Any!]!): [_Entity]! projects: [Project] }
        type Project { id: ID! _service: Int }
        ",
    ))
    .unwrap();

    assert_eq!(type_names(&schema), ["Project", "Query"]);
    assert_eq!(
        schema.types["Query"].fields,
        [field("projects", "[Project]")]
    );
    assert_eq!(
        schema.types["Project"].fields,
        [field("id", "ID!"), field("_service", "Int")]
    );
}

#[test]
fn a_reference_to_a_skipped_built_in_or_a_missing_type_keeps_its_reference_and_does_not_compose() {
    let schema = parse(&linked(
        "
        scalar FieldSet
        type Query { x: FieldSet y: Missing z: String }
        ",
    ))
    .unwrap();

    assert_eq!(type_names(&schema), ["Query"]);
    assert_eq!(
        schema.types["Query"].fields,
        [
            field("x", "FieldSet"),
            field("y", "Missing"),
            field("z", "String")
        ]
    );
    let errors = SupergraphComposer::compose(&[schema]).unwrap_err();
    let codes: Vec<(CompositionCode, &str)> = errors
        .errors()
        .iter()
        .map(|error| (error.code(), error.coordinate()))
        .collect();
    assert_eq!(
        codes,
        [
            (CompositionCode::ReservedName, "FieldSet"),
            (CompositionCode::UndefinedType, "Missing"),
        ]
    );
}

#[test]
fn a_schema_definition_names_the_roots_and_the_built_in_root_fields_follow_it() {
    let sdl = r#"schema @link(url: "https://specs.apollo.dev/federation/v2.3") {
          query: RootQuery mutation: RootMutation subscription: RootSubscription
        }
        type RootQuery { _service: Int a: Int }
        type Query { _entities: Int }"#;

    let schema = parse(sdl).unwrap();

    assert_eq!(
        schema.roots,
        RootTypes {
            query: "RootQuery".to_owned(),
            mutation: "RootMutation".to_owned(),
            subscription: "RootSubscription".to_owned(),
        }
    );
    assert_eq!(schema.types["RootQuery"].fields, [field("a", "Int")]);
    assert_eq!(schema.types["Query"].fields, [field("_entities", "Int")]);
}

#[test]
fn a_key_field_set_is_written_with_single_spaces() {
    let schema = parse(&linked(
        "type Project @key(fields: \"  id \t organization {  id }  \") { id: ID! }",
    ))
    .unwrap();

    assert_eq!(
        schema.types["Project"].keys,
        [key("id organization { id }", true)]
    );
}

#[rstest]
#[case::without_fields(
    "type Project @key { id: ID! }",
    "The directive @key needs a non-empty string argument fields."
)]
#[case::fields_not_a_string(
    "type Project @key(fields: 1) { id: ID! }",
    "The directive @key needs a non-empty string argument fields."
)]
#[case::blank_fields(
    r#"type Project @key(fields: "  ") { id: ID! }"#,
    "The directive @key needs a non-empty string argument fields."
)]
#[case::resolvable_not_a_boolean(
    r#"type Project @key(fields: "id", resolvable: "no") { id: ID! }"#,
    "The argument resolvable of the directive @key must be a boolean."
)]
fn a_key_without_a_field_set_or_with_a_wrong_resolvable_is_malformed_at_the_directive(
    #[case] body: &str,
    #[case] message: &str,
) {
    let error = parse(&linked(&format!("\n  {body}"))).unwrap_err();

    assert_eq!(error, malformed(message, 3, 16));
}

#[test]
fn a_document_over_the_size_limit_is_refused_before_parsing() {
    let sdl = linked(&" ".repeat(GraphQlSpec::MAX_SDL_BYTES));

    assert_eq!(
        parse(&sdl).unwrap_err(),
        InvalidSubgraph::Spec(InvalidSpec::TooLarge {
            limit: GraphQlSpec::MAX_SDL_BYTES
        })
    );
}

#[test]
fn a_document_that_does_not_parse_is_malformed() {
    let error = parse("type Query {").unwrap_err();

    assert!(matches!(
        error,
        InvalidSubgraph::Spec(InvalidSpec::Malformed { .. })
    ));
    assert_eq!(error.code(), None);
}
