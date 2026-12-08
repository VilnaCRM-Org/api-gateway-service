use async_graphql::Value as ConstValue;
use rstest::rstest;
use serde_json::{Value as Json, json};

use super::SchemaNormalizer;

fn value(json: Json) -> ConstValue {
    ConstValue::from_json(json).unwrap()
}

fn normalized(json: Json) -> Json {
    SchemaNormalizer::normalize(value(json))
        .into_json()
        .unwrap()
}

/// A 3.0 document whose only schema is `schema`, under `components.schemas.Thing`.
fn document_30(schema: Json) -> Json {
    let mut document = json!({
        "openapi": "3.0.3",
        "info": {"title": "Core", "version": "1"},
        "paths": {},
        "components": {"schemas": {"Thing": null}}
    });
    document["components"]["schemas"]["Thing"] = schema;
    document
}

fn normalized_schema(schema: Json) -> Json {
    normalized(document_30(schema))["components"]["schemas"]["Thing"].clone()
}

/// The member names of the normalised schema, in the order of the normalised value (the order of a
/// `serde_json` object depends on a crate feature, so it is read from the value itself).
fn schema_keys(schema: Json) -> Vec<String> {
    let ConstValue::Object(document) = SchemaNormalizer::normalize(value(document_30(schema)))
    else {
        panic!("the document is an object");
    };
    let Some(ConstValue::Object(components)) = document.get("components") else {
        panic!("the document has components");
    };
    let Some(ConstValue::Object(schemas)) = components.get("schemas") else {
        panic!("the components have schemas");
    };
    let Some(ConstValue::Object(thing)) = schemas.get("Thing") else {
        panic!("the schemas hold Thing");
    };
    thing.keys().map(|name| name.as_str().to_owned()).collect()
}

#[test]
fn nullable_type_becomes_a_union_with_null() {
    let schema = normalized_schema(json!({"type": "string", "nullable": true}));

    assert_eq!(schema, json!({"type": ["string", "null"]}));
}

#[test]
fn nullable_list_type_gains_null_once() {
    assert_eq!(
        normalized_schema(json!({"type": ["string", "integer"], "nullable": true})),
        json!({"type": ["string", "integer", "null"]})
    );
    assert_eq!(
        normalized_schema(json!({"type": ["string", "null"], "nullable": true})),
        json!({"type": ["string", "null"]})
    );
}

#[test]
fn nullable_enum_gains_null_once() {
    assert_eq!(
        normalized_schema(json!({"type": "string", "enum": ["a", "b"], "nullable": true})),
        json!({"type": ["string", "null"], "enum": ["a", "b", null]})
    );
    assert_eq!(
        normalized_schema(json!({"type": "string", "enum": ["a", null], "nullable": true})),
        json!({"type": ["string", "null"], "enum": ["a", null]})
    );
}

#[test]
fn nullable_without_a_type_is_dropped() {
    assert_eq!(
        normalized_schema(json!({"enum": ["a"], "nullable": true})),
        json!({"enum": ["a"]})
    );
    assert_eq!(
        normalized_schema(
            json!({"allOf": [{"$ref": "#/components/schemas/Other"}], "nullable": true})
        ),
        json!({"allOf": [{"$ref": "#/components/schemas/Other"}]})
    );
}

#[test]
fn nullable_false_is_dropped_and_the_type_kept() {
    assert_eq!(
        normalized_schema(json!({"type": "string", "nullable": false})),
        json!({"type": "string"})
    );
}

#[test]
fn nullable_that_is_not_a_boolean_is_kept() {
    assert_eq!(
        normalized_schema(json!({"type": "string", "nullable": "yes"})),
        json!({"type": "string", "nullable": "yes"})
    );
}

#[test]
fn nullable_with_a_type_that_is_neither_text_nor_list_keeps_the_type() {
    assert_eq!(
        normalized_schema(json!({"type": 7, "nullable": true})),
        json!({"type": 7})
    );
}

#[rstest]
#[case::minimum("minimum", "exclusiveMinimum")]
#[case::maximum("maximum", "exclusiveMaximum")]
fn boolean_exclusive_bound_takes_the_bound_value(#[case] bound: &str, #[case] exclusive: &str) {
    let input =
        json!({"type": "integer", bound: 1, exclusive: true, "format": "int32", "title": "t"});

    assert_eq!(
        normalized_schema(input.clone()),
        json!({"type": "integer", exclusive: 1, "format": "int32", "title": "t"})
    );
    assert_eq!(
        schema_keys(input),
        vec!["type", exclusive, "format", "title"]
    );
}

#[rstest]
#[case::minimum("minimum", "exclusiveMinimum")]
#[case::maximum("maximum", "exclusiveMaximum")]
fn false_exclusive_bound_is_dropped_and_the_bound_kept(
    #[case] bound: &str,
    #[case] exclusive: &str,
) {
    assert_eq!(
        normalized_schema(json!({"type": "number", bound: 2.5, exclusive: false})),
        json!({"type": "number", bound: 2.5})
    );
}

#[rstest]
#[case::minimum("exclusiveMinimum")]
#[case::maximum("exclusiveMaximum")]
fn true_exclusive_bound_without_a_bound_is_dropped(#[case] exclusive: &str) {
    assert_eq!(
        normalized_schema(json!({"type": "integer", exclusive: true})),
        json!({"type": "integer"})
    );
}

#[rstest]
#[case::minimum("minimum", "exclusiveMinimum")]
#[case::maximum("maximum", "exclusiveMaximum")]
fn numeric_exclusive_bound_is_kept(#[case] bound: &str, #[case] exclusive: &str) {
    assert_eq!(
        normalized_schema(json!({"type": "integer", bound: 0, exclusive: 3})),
        json!({"type": "integer", bound: 0, exclusive: 3})
    );
}

#[test]
fn both_bounds_and_nullable_are_normalised_together() {
    assert_eq!(
        normalized_schema(json!({
            "type": "integer",
            "nullable": true,
            "minimum": 1,
            "exclusiveMinimum": true,
            "maximum": 10,
            "exclusiveMaximum": true
        })),
        json!({"type": ["integer", "null"], "exclusiveMinimum": 1, "exclusiveMaximum": 10})
    );
}

#[test]
fn nested_schemas_are_normalised_everywhere_in_the_document() {
    let document = json!({
        "openapi": "3.0.1",
        "paths": {
            "/things": {
                "get": {
                    "parameters": [
                        {"name": "limit", "in": "query", "schema": {"type": "integer", "minimum": 0, "exclusiveMinimum": true}}
                    ],
                    "responses": {
                        "200": {"content": {"application/json": {"schema": {
                            "type": "array",
                            "items": {"type": "object", "properties": {
                                "name": {"type": "string", "nullable": true},
                                "nullable": {"type": "boolean"}
                            }}
                        }}}}
                    }
                }
            }
        }
    });

    let result = normalized(document);

    assert_eq!(
        result["paths"]["/things"]["get"]["parameters"][0]["schema"],
        json!({"type": "integer", "exclusiveMinimum": 0})
    );
    assert_eq!(
        result["paths"]["/things"]["get"]["responses"]["200"]["content"]["application/json"]["schema"]
            ["items"]["properties"],
        json!({"name": {"type": ["string", "null"]}, "nullable": {"type": "boolean"}})
    );
}

#[test]
fn literal_values_are_not_rewritten() {
    let schema = json!({
        "type": "object",
        "example": {"nullable": true, "type": "string"},
        "default": {"nullable": true, "type": "string"},
        "enum": [{"nullable": true, "type": "string"}],
        "x-extension": {"nullable": true, "type": "string"},
        "properties": {
            "example": {"type": "string", "nullable": true}
        }
    });

    let result = normalized_schema(schema);

    assert_eq!(
        result["example"],
        json!({"nullable": true, "type": "string"})
    );
    assert_eq!(
        result["default"],
        json!({"nullable": true, "type": "string"})
    );
    assert_eq!(
        result["enum"],
        json!([{"nullable": true, "type": "string"}])
    );
    assert_eq!(
        result["x-extension"],
        json!({"nullable": true, "type": "string"})
    );
    assert_eq!(
        result["properties"]["example"],
        json!({"type": ["string", "null"]})
    );
}

#[test]
fn examples_of_a_media_type_are_not_rewritten() {
    let document = json!({
        "openapi": "3.0.0",
        "paths": {"/x": {"get": {"responses": {"200": {"content": {"application/json": {
            "examples": {"one": {"value": {"nullable": true, "type": "string"}}}
        }}}}}}}
    });

    let result = normalized(document.clone());

    assert_eq!(result, document);
}

#[test]
fn every_schema_of_a_list_is_normalised() {
    assert_eq!(
        normalized_schema(json!({"oneOf": [
            {"type": "string", "nullable": true},
            {"type": "integer", "maximum": 5, "exclusiveMaximum": true}
        ]})),
        json!({"oneOf": [
            {"type": ["string", "null"]},
            {"type": "integer", "exclusiveMaximum": 5}
        ]})
    );
}

#[test]
fn key_order_of_the_schema_is_kept() {
    let keys = schema_keys(json!({
        "description": "d",
        "type": "string",
        "nullable": true,
        "format": "uuid",
        "title": "t"
    }));

    assert_eq!(keys, vec!["description", "type", "format", "title"]);
}

#[rstest]
#[case::v310("3.1.0")]
#[case::v311("3.1.1")]
#[case::v20("2.0")]
fn document_that_is_not_3_0_is_unchanged(#[case] version: &str) {
    let document = json!({
        "openapi": version,
        "components": {"schemas": {"Thing": {
            "type": "integer",
            "nullable": true,
            "minimum": 1,
            "exclusiveMinimum": true
        }}}
    });

    assert_eq!(normalized(document.clone()), document);
}

#[test]
fn document_without_a_text_version_is_unchanged() {
    let numeric = json!({"openapi": 3.0, "components": {"schemas": {"T": {"type": "string", "nullable": true}}}});
    let missing = json!({"components": {"schemas": {"T": {"type": "string", "nullable": true}}}});

    assert_eq!(normalized(numeric.clone()), numeric);
    assert_eq!(normalized(missing.clone()), missing);
}

#[test]
fn value_that_is_not_an_object_is_unchanged() {
    assert_eq!(normalized(json!([1, 2])), json!([1, 2]));
    assert_eq!(normalized(json!("3.0.0")), json!("3.0.0"));
}

#[test]
fn the_version_prefix_must_be_3_0_followed_by_a_dot() {
    let document = json!({"openapi": "3.00", "components": {"schemas": {"T": {"type": "string", "nullable": true}}}});

    assert_eq!(normalized(document.clone()), document);
}

#[test]
fn scalar_members_of_a_3_0_document_are_unchanged() {
    let document =
        json!({"openapi": "3.0.2", "info": {"title": "T", "version": "1"}, "x": [true, 1, null]});

    assert_eq!(normalized(document.clone()), document);
}

#[test]
fn entries_of_a_name_map_are_normalised_whatever_their_name() {
    let document = json!({
        "openapi": "3.0.3",
        "paths": {"/x": {"get": {"responses": {
            "default": {"content": {"application/json": {"schema": {"type": "string", "nullable": true}}}}
        }}}},
        "components": {"schemas": {"x-thing": {"type": "integer", "nullable": true}}}
    });

    let result = normalized(document);

    assert_eq!(
        result["paths"]["/x"]["get"]["responses"]["default"]["content"]["application/json"]["schema"],
        json!({"type": ["string", "null"]})
    );
    assert_eq!(
        result["components"]["schemas"]["x-thing"],
        json!({"type": ["integer", "null"]})
    );
}
