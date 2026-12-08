use std::collections::BTreeSet;

use async_graphql::{Name, Value};
use axum::Json;
use iam_domain::ServiceName;
use rstest::rstest;

use super::{ComponentPrefixer, PrefixedDocument};

fn value(json: &str) -> Value {
    Json::<Value>::from_bytes(json.as_bytes()).unwrap().0
}

fn prefix(service: &str, json: &str) -> PrefixedDocument {
    ComponentPrefixer::new(ServiceName::new(service).unwrap()).prefix(value(json))
}

fn unresolved(references: &[&str]) -> BTreeSet<String> {
    references
        .iter()
        .map(|reference| (*reference).to_owned())
        .collect()
}

#[test]
fn renames_a_schema_and_rewrites_every_reference_to_it_at_any_depth() {
    let prefixed = prefix(
        "core",
        r##"{
          "openapi": "3.1.0",
          "paths": {"/api/projects": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "array",
              "items": {"$ref": "#/components/schemas/Project"}}}}}}}}},
          "components": {"schemas": {
            "Project": {"type": "object", "properties": {"id": {"type": "string"}}},
            "Page": {"type": "object", "properties": {"items": {"type": "array",
              "items": {"allOf": [{"$ref": "#/components/schemas/Project"}]}}}}
          }}
        }"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{
          "openapi": "3.1.0",
          "paths": {"/api/projects": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "array",
              "items": {"$ref": "#/components/schemas/core.Project"}}}}}}}}},
          "components": {"schemas": {
            "core.Project": {"type": "object", "properties": {"id": {"type": "string"}}},
            "core.Page": {"type": "object", "properties": {"items": {"type": "array",
              "items": {"allOf": [{"$ref": "#/components/schemas/core.Project"}]}}}}
          }}
        }"##
        )
    );
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn keeps_the_order_of_the_components() {
    let prefixed = prefix(
        "core",
        r#"{"components": {"schemas": {"Zeta": {}, "Alpha": {}, "Mid": {}}}}"#,
    );

    let Value::Object(root) = prefixed.document else {
        panic!("expected an object");
    };
    let Some(Value::Object(components)) = root.get("components") else {
        panic!("expected components");
    };
    let Some(Value::Object(schemas)) = components.get("schemas") else {
        panic!("expected schemas");
    };
    let names: Vec<&str> = schemas.keys().map(Name::as_str).collect();
    assert_eq!(names, ["core.Zeta", "core.Alpha", "core.Mid"]);
}

#[rstest]
#[case::schemas("schemas")]
#[case::responses("responses")]
#[case::parameters("parameters")]
#[case::examples("examples")]
#[case::request_bodies("requestBodies")]
#[case::headers("headers")]
#[case::links("links")]
#[case::callbacks("callbacks")]
#[case::path_items("pathItems")]
fn renames_and_references_every_component_kind(#[case] kind: &str) {
    let prefixed = prefix(
        "user",
        &format!(
            r##"{{"paths": {{"/api/users": {{"x-use": {{"$ref": "#/components/{kind}/Item"}}}}}},
               "components": {{"{kind}": {{"Item": {{"description": "an item"}}}}}}}}"##
        ),
    );

    assert_eq!(
        prefixed.document,
        value(&format!(
            r##"{{"paths": {{"/api/users": {{"x-use": {{"$ref": "#/components/{kind}/user.Item"}}}}}},
               "components": {{"{kind}": {{"user.Item": {{"description": "an item"}}}}}}}}"##
        ))
    );
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn renames_every_kind_of_one_document_consistently() {
    let prefixed = prefix(
        "core",
        r##"{"components": {
          "schemas": {"Error": {"type": "object"}},
          "responses": {"Error": {"description": "failed",
            "headers": {"X-Trace": {"$ref": "#/components/headers/Error"}},
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}}},
          "headers": {"Error": {"schema": {"type": "string"}}}
        }}"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{"components": {
          "schemas": {"core.Error": {"type": "object"}},
          "responses": {"core.Error": {"description": "failed",
            "headers": {"X-Trace": {"$ref": "#/components/headers/core.Error"}},
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/core.Error"}}}}},
          "headers": {"core.Error": {"schema": {"type": "string"}}}
        }}"##
        )
    );
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn drops_the_security_schemes_and_keeps_other_members_of_components() {
    let prefixed = prefix(
        "core",
        r#"{"components": {
          "securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}},
          "x-owner": {"Team": "core"}
        }}"#,
    );

    assert_eq!(
        prefixed.document,
        value(r#"{"components": {"x-owner": {"Team": "core"}}}"#)
    );
}

#[test]
fn rewrites_a_reference_into_a_component_and_keeps_its_pointer_tail() {
    let prefixed = prefix(
        "core",
        r##"{"x-id": {"$ref": "#/components/schemas/Project/properties/id"},
           "components": {"schemas": {"Project": {"properties": {"id": {"type": "string"}}}}}}"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{"x-id": {"$ref": "#/components/schemas/core.Project/properties/id"},
           "components": {"schemas": {"core.Project": {"properties": {"id": {"type": "string"}}}}}}"##
        )
    );
    assert!(prefixed.unresolved_references.is_empty());
}

#[rstest]
#[case::external_file("other.json#/components/schemas/Project")]
#[case::external_url("https://example.test/spec.json")]
#[case::missing_name("#/components/schemas/Missing")]
#[case::name_of_another_kind("#/components/responses/Project")]
#[case::unknown_kind("#/components/widgets/Project")]
#[case::dropped_security_scheme("#/components/securitySchemes/bearer")]
#[case::kind_without_name("#/components/schemas")]
#[case::empty_name("#/components/schemas/")]
#[case::empty("")]
fn leaves_an_unresolvable_reference_unchanged_and_reports_it(#[case] reference: &str) {
    let json = format!(
        r#"{{"x-use": {{"$ref": "{reference}"}},
           "components": {{"schemas": {{"Project": {{}}}},
             "securitySchemes": {{"bearer": {{"type": "http"}}}}}}}}"#
    );

    let prefixed = prefix("core", &json);

    assert_eq!(
        prefixed.document,
        value(&format!(
            r#"{{"x-use": {{"$ref": "{reference}"}}, "components": {{"schemas": {{"core.Project": {{}}}}}}}}"#
        ))
    );
    assert_eq!(prefixed.unresolved_references, unresolved(&[reference]));
}

#[rstest]
#[case::document_root("#")]
#[case::path_item("#/paths/~1api~1projects")]
#[case::components_member("#/componentsX/schemas/Project")]
fn leaves_an_internal_reference_outside_the_components_unchanged_and_unreported(
    #[case] reference: &str,
) {
    let json = format!(r#"{{"x-use": {{"$ref": "{reference}"}}}}"#);

    let prefixed = prefix("core", &json);

    assert_eq!(prefixed.document, value(&json));
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn reports_each_unresolvable_reference_once() {
    let prefixed = prefix(
        "core",
        r##"{"a": {"$ref": "#/components/schemas/Zed"},
           "b": [{"$ref": "#/components/schemas/Abe"}, {"$ref": "#/components/schemas/Zed"}]}"##,
    );

    assert_eq!(
        prefixed.unresolved_references,
        unresolved(&["#/components/schemas/Abe", "#/components/schemas/Zed"])
    );
}

#[test]
fn leaves_a_ref_member_that_is_not_a_string_alone_and_walks_into_it() {
    let prefixed = prefix(
        "core",
        r##"{"components": {"schemas": {"Holder": {"type": "object", "properties": {
          "$ref": {"$ref": "#/components/schemas/Holder"}}}}}}"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{"components": {"schemas": {"core.Holder": {"type": "object", "properties": {
          "$ref": {"$ref": "#/components/schemas/core.Holder"}}}}}}"##
        )
    );
}

#[test]
fn rewrites_the_discriminator_mapping_by_reference_and_by_name() {
    let prefixed = prefix(
        "core",
        r##"{"components": {"schemas": {
          "Cat": {}, "Dog": {},
          "Pet": {"discriminator": {"propertyName": "kind", "mapping": {
            "cat": "#/components/schemas/Cat",
            "dog": "Dog",
            "fox": "Fox",
            "owl": "#/components/schemas/Owl",
            "eel": "https://example.test/eel.json",
            "doc": "#",
            "count": 3
          }}}
        }}}"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{"components": {"schemas": {
          "core.Cat": {}, "core.Dog": {},
          "core.Pet": {"discriminator": {"propertyName": "kind", "mapping": {
            "cat": "#/components/schemas/core.Cat",
            "dog": "core.Dog",
            "fox": "Fox",
            "owl": "#/components/schemas/Owl",
            "eel": "https://example.test/eel.json",
            "doc": "#",
            "count": 3
          }}}
        }}}"##
        )
    );
    assert_eq!(
        prefixed.unresolved_references,
        unresolved(&[
            "#/components/schemas/Owl",
            "Fox",
            "https://example.test/eel.json"
        ])
    );
}

#[test]
fn walks_a_discriminator_without_a_mapping_and_a_mapping_that_is_not_an_object() {
    let json = r#"{"a": {"discriminator": {"propertyName": "kind"}},
       "b": {"discriminator": {"propertyName": "kind", "mapping": ["Cat"]}},
       "c": {"discriminator": "kind"}}"#;

    let prefixed = prefix("core", json);

    assert_eq!(prefixed.document, value(json));
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn walks_into_a_property_named_discriminator() {
    let prefixed = prefix(
        "core",
        r##"{"components": {"schemas": {"Kind": {}, "Pet": {"properties": {
          "discriminator": {"$ref": "#/components/schemas/Kind"}}}}}}"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{"components": {"schemas": {"core.Kind": {}, "core.Pet": {"properties": {
          "discriminator": {"$ref": "#/components/schemas/core.Kind"}}}}}}"##
        )
    );
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn walks_into_lists_and_scalars_of_every_shape() {
    let json = r##"{"list": [null, true, 1.5, "text", [{"$ref": "#/components/schemas/A"}]],
       "components": {"schemas": {"A": {"enum": [null, false, 2, "x"]}}}}"##;

    let prefixed = prefix("core", json);

    assert_eq!(
        prefixed.document,
        value(
            r##"{"list": [null, true, 1.5, "text", [{"$ref": "#/components/schemas/core.A"}]],
       "components": {"schemas": {"core.A": {"enum": [null, false, 2, "x"]}}}}"##
        )
    );
}

#[rstest]
#[case::not_an_object(r#"["components"]"#)]
#[case::without_components(r#"{"openapi": "3.1.0"}"#)]
#[case::components_not_an_object(r#"{"components": []}"#)]
#[case::kind_not_an_object(r#"{"components": {"schemas": ["Project"]}}"#)]
fn leaves_a_document_without_component_maps_unchanged(#[case] json: &str) {
    let prefixed = prefix("core", json);

    assert_eq!(prefixed.document, value(json));
    assert!(prefixed.unresolved_references.is_empty());
}

#[test]
fn prefixes_with_the_name_of_the_service() {
    let prefixed = prefix(
        "notification-center",
        r##"{"x": {"$ref": "#/components/schemas/Message"},
           "components": {"schemas": {"Message": {}}}}"##,
    );

    assert_eq!(
        prefixed.document,
        value(
            r##"{"x": {"$ref": "#/components/schemas/notification-center.Message"},
           "components": {"schemas": {"notification-center.Message": {}}}}"##
        )
    );
}

#[test]
fn names_its_service() {
    let prefixer = ComponentPrefixer::new(ServiceName::new("core").unwrap());

    assert_eq!(prefixer.service().as_str(), "core");
}
