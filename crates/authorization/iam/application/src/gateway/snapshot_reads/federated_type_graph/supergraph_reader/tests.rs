use iam_domain::{GraphQlCoordinate, InvalidSpec, ServiceName};
use rstest::rstest;

use super::{SupergraphParts, read};

const GRAPHS: &str = r#"
enum join__Graph {
  A @join__graph(name: "alpha", url: "http://alpha:8080/graphql")
  B @join__graph(name: "beta", url: "http://beta:8080/graphql")
}
"#;

fn parts(body: &str) -> SupergraphParts {
    read(&format!("{GRAPHS}{body}")).unwrap()
}

fn error(sdl: &str) -> String {
    let error = read(sdl).unwrap_err();
    assert!(
        matches!(error, InvalidSpec::Malformed { .. }),
        "unexpected error: {error:?}"
    );
    error.to_string()
}

fn owners<'a>(parts: &'a SupergraphParts, at: &str) -> Vec<&'a str> {
    parts.fields[&GraphQlCoordinate::parse(at).unwrap()]
        .owners()
        .iter()
        .map(ServiceName::as_str)
        .collect()
}

#[test]
fn a_field_without_a_graph_of_its_own_is_owned_by_every_graph_of_its_type() {
    let parts = parts(
        "type T @join__type(graph: A) @join__type(graph: B) { plain: Int, bare: Int @join__field }",
    );

    assert_eq!(owners(&parts, "T.plain"), ["alpha", "beta"]);
    assert_eq!(owners(&parts, "T.bare"), ["alpha", "beta"]);
}

#[test]
fn a_graph_that_marks_the_field_external_or_overridden_does_not_own_it() {
    let parts = parts(
        "type T @join__type(graph: A) @join__type(graph: B) {
          moved: Int @join__field(graph: A, usedOverridden: true) @join__field(graph: B, external: false)
          kept: Int @join__field(graph: A, external: true) @join__field(graph: B)
          gone: Int @join__field(graph: A, external: true)
        }",
    );

    assert_eq!(owners(&parts, "T.moved"), ["beta"]);
    assert_eq!(owners(&parts, "T.kept"), ["beta"]);
    assert_eq!(owners(&parts, "T.gone"), Vec::<&str>::new());
}

fn hinted(parts: &SupergraphParts, at: &str) -> bool {
    parts.fields[&GraphQlCoordinate::parse(at).unwrap()].has_federation_hints()
}

#[rstest]
#[case::requires("@join__field(graph: A, requires: \"id\")")]
#[case::provides("@join__field(graph: A, provides: \"id\")")]
#[case::external("@join__field(graph: B, external: true) @join__field(graph: A)")]
#[case::external_false("@join__field(graph: A, external: false)")]
#[case::overridden(
    "@join__field(graph: A, override: \"beta\") @join__field(graph: B, usedOverridden: true)"
)]
#[case::progressive_override(
    "@join__field(graph: A, override: \"beta\", overrideLabel: \"percent(5)\")"
)]
fn a_field_planned_across_graphs_carries_federation_hints(#[case] directives: &str) {
    let parts = parts(&format!(
        "type T @join__type(graph: A) @join__type(graph: B) {{ hinted: Int {directives} }}"
    ));

    assert!(hinted(&parts, "T.hinted"));
}

#[test]
fn a_field_of_its_graphs_alone_carries_no_federation_hint() {
    let parts = parts(
        "type T @join__type(graph: A) @join__type(graph: B, key: \"id\") {
          plain: Int
          typed: Int @join__field(graph: A, type: \"Int\")
          other: Int @join__other(requires: \"id\")
        }",
    );

    assert!(!hinted(&parts, "T.plain"));
    assert!(!hinted(&parts, "T.typed"));
    assert!(!hinted(&parts, "T.other"));
}

#[test]
fn a_join_directive_without_a_graph_adds_no_owner() {
    let parts = parts(
        "type T @join__type @join__type(graph: B) {
          plain: Int
          mixed: Int @join__field @join__field(graph: A)
        }",
    );

    assert_eq!(owners(&parts, "T.plain"), ["beta"]);
    assert_eq!(owners(&parts, "T.mixed"), ["alpha"]);
}

#[test]
fn a_type_without_join_directives_and_its_fields_have_no_owner() {
    let parts = parts("type T { plain: Int }");

    assert_eq!(owners(&parts, "T.plain"), Vec::<&str>::new());
}

#[test]
fn a_document_without_graphs_has_no_subgraph() {
    let parts = read("schema { query: Query } type Query { plain: Int }").unwrap();

    assert_eq!(parts.subgraphs, Vec::<ServiceName>::new());
    assert_eq!(parts.types.field_count(), 1);
}

#[rstest]
#[case::unknown_graph(
    "type T @join__type(graph: C) { x: Int }",
    "The graph C is no value of join__Graph."
)]
#[case::graph_as_a_string(
    r#"type T @join__type(graph: "A") { x: Int }"#,
    "is no value of join__Graph."
)]
#[case::field_graph_unknown(
    "type T { x: Int @join__field(graph: C) }",
    "The graph C is no value of join__Graph."
)]
#[case::reserved_type_name("type __T { x: Int }", "The name __T is not allowed in a coordinate.")]
#[case::reserved_field_name("type T { __x: Int }", "The name __x is not allowed in a coordinate.")]
#[case::reserved_return_type("type T { x: __R }", "The name __R is not allowed in a coordinate.")]
#[case::reserved_interface(
    "type T implements __I { x: Int }",
    "The name __I is not allowed in a coordinate."
)]
#[case::reserved_member("union U = __M", "The name __M is not allowed in a coordinate.")]
fn a_name_or_a_graph_that_no_graph_can_hold_is_malformed(
    #[case] body: &str,
    #[case] message: &str,
) {
    assert!(error(&format!("{GRAPHS}{body}")).contains(message));
}

#[rstest]
#[case::no_graph_directive("enum join__Graph { C }")]
#[case::name_not_a_string(r#"enum join__Graph { C @join__graph(name: 1, url: "http://c") }"#)]
#[case::name_not_a_service(
    r#"enum join__Graph { C @join__graph(name: "Not A Service", url: "http://c") }"#
)]
#[case::name_missing(r#"enum join__Graph { C @join__graph(url: "http://c") }"#)]
fn a_graph_that_names_no_service_is_malformed(#[case] graphs: &str) {
    assert!(error(graphs).contains("The graph C names no service."));
}

#[test]
fn a_join_graph_that_is_no_enum_defines_no_graph() {
    let message = error("scalar join__Graph type T @join__type(graph: A) { x: Int }");

    assert!(message.contains("The graph A is no value of join__Graph."));
}

#[test]
fn a_field_defined_twice_is_refused_by_the_type_graph() {
    let error = read("type T { x: Int } extend type T { x: Int }").unwrap_err();

    assert!(matches!(error, InvalidSpec::DuplicateField { .. }));
}

#[test]
fn a_document_that_does_not_parse_or_nests_too_deep_is_malformed() {
    error("type {");
    error(&format!(
        "type T {{ x: {}Int{} }}",
        "[".repeat(80),
        "]".repeat(80)
    ));
}
