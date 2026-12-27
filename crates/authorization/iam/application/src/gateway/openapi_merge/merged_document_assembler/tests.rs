use std::collections::{BTreeMap, BTreeSet};

use async_graphql::Value;
use iam_domain::{HttpMethod, RouteHost, ServiceName};
use rstest::rstest;
use serde_json::{Value as Json, json};

use super::{MergedDocument, MergedDocumentAssembler, OperationAccess, Parts, ServiceDocument};

fn service(name: &str) -> ServiceName {
    ServiceName::new(name).unwrap()
}

fn document(service_name: &str, json: Json) -> ServiceDocument {
    ServiceDocument {
        service: service(service_name),
        document: Value::from_json(json).unwrap(),
    }
}

/// The access each listed `(service, method, path)` has; every other operation is not covered.
fn coverage(
    covered: &[(&str, HttpMethod, &str, OperationAccess)],
) -> impl Fn(&ServiceName, HttpMethod, &str) -> Option<OperationAccess> {
    let covered: Vec<(String, HttpMethod, String, OperationAccess)> = covered
        .iter()
        .map(|(name, method, path, access)| {
            ((*name).to_owned(), *method, (*path).to_owned(), *access)
        })
        .collect();
    move |service: &ServiceName, method: HttpMethod, path: &str| {
        covered
            .iter()
            .find(|(name, covered_method, covered_path, _)| {
                name == service.as_str() && *covered_method == method && covered_path == path
            })
            .map(|(_, _, _, access)| *access)
    }
}

fn assemble(
    services: Vec<ServiceDocument>,
    covered: &[(&str, HttpMethod, &str, OperationAccess)],
) -> MergedDocument {
    MergedDocumentAssembler::new(RouteHost::new("api.example").unwrap())
        .assemble(services, &coverage(covered))
}

fn assembled_json(
    services: Vec<ServiceDocument>,
    covered: &[(&str, HttpMethod, &str, OperationAccess)],
) -> Json {
    assemble(services, covered).document.into_json().unwrap()
}

fn keys(json: &Json) -> Vec<String> {
    json.as_object().unwrap().keys().cloned().collect()
}

const AUTHENTICATED: OperationAccess = OperationAccess::Authenticated;
const ANONYMOUS: OperationAccess = OperationAccess::Anonymous;

fn bearer() -> Json {
    json!([{"bearerAuth": []}])
}

fn security_schemes() -> Json {
    json!({"bearerAuth": {"type": "http", "scheme": "bearer", "bearerFormat": "JWT"}})
}

fn core_document() -> Json {
    json!({
        "openapi": "3.0.3",
        "info": {"title": "Core", "version": "4.2.0"},
        "servers": [{"url": "https://core.internal"}],
        "security": [{"oauth": []}],
        "tags": [{"name": "Projects"}],
        "paths": {
            "/projects": {
                "get": {
                    "operationId": "listProjects",
                    "tags": ["Projects"],
                    "responses": {"200": {"description": "ok", "content": {"application/json": {
                        "schema": {"$ref": "#/components/schemas/Project"}
                    }}}}
                },
                "post": {"operationId": "createProject", "responses": {"201": {"description": "created"}}}
            },
            "/projects/{id}": {
                "get": {"operationId": "getProject", "responses": {"200": {"description": "ok"}}}
            }
        },
        "components": {
            "schemas": {"Project": {"type": "string", "nullable": true}},
            "securitySchemes": {"oauth": {"type": "oauth2"}}
        }
    })
}

fn user_document() -> Json {
    json!({
        "openapi": "3.1.0",
        "info": {"title": "User", "version": "1.0.0"},
        "paths": {
            "/users": {"get": {"operationId": "listUsers", "tags": ["Users", "Admin"], "responses": {
                "200": {"description": "ok", "content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Project"}
                }}}
            }}},
            "/internal": {"get": {"operationId": "internal", "responses": {}}}
        },
        "components": {"schemas": {"Project": {"type": "object"}}}
    })
}

#[test]
fn assembles_the_covered_operations_of_two_services_into_one_document() {
    let assembled = assembled_json(
        vec![
            document("core", core_document()),
            document("user", user_document()),
        ],
        &[
            ("core", HttpMethod::Get, "/projects", AUTHENTICATED),
            ("core", HttpMethod::Get, "/projects/{id}", AUTHENTICATED),
            ("user", HttpMethod::Get, "/users", ANONYMOUS),
        ],
    );

    assert_eq!(
        assembled,
        json!({
            "openapi": "3.1.0",
            "info": {"title": "api.example", "version": "1.0.0"},
            "servers": [{"url": "https://api.example"}],
            "tags": [{"name": "core"}, {"name": "user"}],
            "paths": {
                "/projects": {
                    "get": {
                        "operationId": "listProjects",
                        "tags": ["core"],
                        "responses": {"200": {"description": "ok", "content": {"application/json": {
                            "schema": {"$ref": "#/components/schemas/core.Project"}
                        }}}},
                        "security": bearer()
                    }
                },
                "/projects/{id}": {
                    "get": {
                        "operationId": "getProject",
                        "responses": {"200": {"description": "ok"}},
                        "tags": ["core"],
                        "security": bearer()
                    }
                },
                "/users": {
                    "get": {
                        "operationId": "listUsers",
                        "tags": ["user"],
                        "responses": {"200": {"description": "ok", "content": {"application/json": {
                            "schema": {"$ref": "#/components/schemas/user.Project"}
                        }}}},
                        "security": []
                    }
                }
            },
            "components": {
                "schemas": {
                    "core.Project": {"type": ["string", "null"]},
                    "user.Project": {"type": "object"}
                },
                "securitySchemes": security_schemes()
            }
        })
    );
    assert_eq!(
        keys(&assembled),
        ["openapi", "info", "servers", "tags", "paths", "components"]
    );
    assert_eq!(
        keys(&assembled["paths"]),
        ["/projects", "/projects/{id}", "/users"]
    );
    assert_eq!(
        keys(&assembled["paths"]["/projects"]["get"]),
        ["operationId", "tags", "responses", "security"]
    );
    assert_eq!(
        keys(&assembled["components"]["schemas"]),
        ["core.Project", "user.Project"]
    );
}

#[test]
fn an_anonymous_operation_carries_no_security_and_every_other_the_bearer_scheme() {
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({"openapi": "3.1.0", "paths": {"/open": {
                "get": {"security": [{"oauth": ["read"]}]},
                "post": {}
            }}}),
        )],
        &[
            ("core", HttpMethod::Get, "/open", ANONYMOUS),
            ("core", HttpMethod::Post, "/open", AUTHENTICATED),
        ],
    );

    assert_eq!(
        assembled["paths"],
        json!({"/open": {
            "get": {"security": [], "tags": ["core"]},
            "post": {"tags": ["core"], "security": bearer()}
        }})
    );
    assert_eq!(
        assembled["components"],
        json!({"securitySchemes": security_schemes()})
    );
}

#[test]
fn operations_of_two_services_on_the_same_path_share_one_path_item() {
    let assembled = assembled_json(
        vec![
            document(
                "core",
                json!({"paths": {"/items": {"get": {"operationId": "a"}}}}),
            ),
            document(
                "user",
                json!({"paths": {"/items": {"post": {"operationId": "b"}}}}),
            ),
        ],
        &[
            ("core", HttpMethod::Get, "/items", AUTHENTICATED),
            ("user", HttpMethod::Post, "/items", AUTHENTICATED),
        ],
    );

    assert_eq!(
        assembled["paths"],
        json!({"/items": {
            "get": {"operationId": "a", "tags": ["core"], "security": bearer()},
            "post": {"operationId": "b", "tags": ["user"], "security": bearer()}
        }})
    );
    assert_eq!(keys(&assembled["paths"]["/items"]), ["get", "post"]);
}

#[test]
fn the_first_service_keeps_a_method_and_path_two_services_both_document() {
    let assembled = assembled_json(
        vec![
            document(
                "core",
                json!({"paths": {"/items": {"get": {"operationId": "a"}}}}),
            ),
            document(
                "user",
                json!({
                    "paths": {"/items": {"get": {
                        "operationId": "b",
                        "responses": {"200": {"$ref": "#/components/responses/Shadowed"}}
                    }}},
                    "components": {"responses": {"Shadowed": {"description": "s"}}}
                }),
            ),
        ],
        &[
            ("core", HttpMethod::Get, "/items", AUTHENTICATED),
            ("user", HttpMethod::Get, "/items", AUTHENTICATED),
        ],
    );

    assert_eq!(
        assembled["paths"]["/items"]["get"]["operationId"],
        json!("a")
    );
    assert_eq!(
        assembled["tags"],
        json!([{"name": "core"}, {"name": "user"}])
    );
    assert_eq!(
        assembled["components"],
        json!({"securitySchemes": security_schemes()})
    );
}

#[test]
fn a_service_without_a_covered_operation_contributes_nothing() {
    let merged = assemble(
        vec![
            document(
                "core",
                json!({
                    "paths": {"/a": {"get": {"$ref": "#/components/schemas/Missing"}}},
                    "components": {"schemas": {"Thing": {}}}
                }),
            ),
            document("user", json!({"paths": {"/b": {"get": {}}}})),
        ],
        &[("user", HttpMethod::Get, "/b", AUTHENTICATED)],
    );
    let assembled = merged.document.into_json().unwrap();

    assert_eq!(assembled["tags"], json!([{"name": "user"}]));
    assert_eq!(keys(&assembled["paths"]), ["/b"]);
    assert_eq!(
        assembled["components"],
        json!({"securitySchemes": security_schemes()})
    );
    assert_eq!(merged.unresolved_references, BTreeMap::new());
}

#[test]
fn no_covered_operation_gives_an_empty_document_with_the_unified_members() {
    assert_eq!(
        assembled_json(
            vec![document("core", json!({"paths": {"/a": {"get": {}}}}))],
            &[]
        ),
        json!({
            "openapi": "3.1.0",
            "info": {"title": "api.example", "version": "1.0.0"},
            "servers": [{"url": "https://api.example"}],
            "tags": [],
            "paths": {},
            "components": {"securitySchemes": security_schemes()}
        })
    );
}

#[rstest]
#[case::get("get", HttpMethod::Get)]
#[case::head("head", HttpMethod::Head)]
#[case::post("post", HttpMethod::Post)]
#[case::put("put", HttpMethod::Put)]
#[case::patch("patch", HttpMethod::Patch)]
#[case::delete("delete", HttpMethod::Delete)]
#[case::options("options", HttpMethod::Options)]
fn selects_each_method_the_route_covers(#[case] key: &str, #[case] method: HttpMethod) {
    let mut item = serde_json::Map::new();
    for other in [
        "get", "head", "post", "put", "patch", "delete", "options", "trace",
    ] {
        item.insert(other.to_owned(), json!({"operationId": other}));
    }
    let assembled = assembled_json(
        vec![document("core", json!({"paths": {"/a": item}}))],
        &[("core", method, "/a", AUTHENTICATED)],
    );

    assert_eq!(
        assembled["paths"],
        json!({"/a": {key: {"operationId": key, "tags": ["core"], "security": bearer()}}})
    );
}

#[test]
fn ignores_members_of_a_path_item_that_are_not_covered_operations() {
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({"paths": {
                "/a": {
                    "summary": "s",
                    "description": "d",
                    "servers": [{"url": "https://core.internal"}],
                    "GET": {},
                    "trace": {},
                    "put": "not an operation",
                    "get": {"operationId": "a"}
                },
                "/b": "not a path item"
            }}),
        )],
        &[
            ("core", HttpMethod::Get, "/a", AUTHENTICATED),
            ("core", HttpMethod::Put, "/a", AUTHENTICATED),
            ("core", HttpMethod::Get, "/b", AUTHENTICATED),
        ],
    );

    assert_eq!(
        assembled["paths"],
        json!({"/a": {"get": {"operationId": "a", "tags": ["core"], "security": bearer()}}})
    );
}

#[test]
fn drops_the_servers_of_an_operation() {
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({"paths": {"/a": {"get": {"servers": [{"url": "https://core.internal"}]}}}}),
        )],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );

    assert_eq!(
        assembled["paths"]["/a"]["get"],
        json!({"tags": ["core"], "security": bearer()})
    );
}

#[test]
fn drops_the_callbacks_of_an_operation_and_the_components_only_they_reach() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"get": {
            "callbacks": {
                "done": {"$ref": "#/components/callbacks/Done"},
                "inline": {"{$request.body#/url}": {"post": {"requestBody": {
                    "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Event"}}}
                }}}}
            },
            "responses": {"200": {"description": "ok"}}
        }}},
        "components": {
            "callbacks": {"Done": {"{$request.body#/url}": {"post": {}}}},
            "schemas": {"Event": {"type": "object"}}
        }
    }));

    assert_eq!(
        assembled["paths"]["/a"]["get"],
        json!({"responses": {"200": {"description": "ok"}}, "tags": ["core"], "security": bearer()})
    );
    assert_eq!(
        assembled["components"],
        json!({"securitySchemes": security_schemes()})
    );
}

#[test]
fn moves_the_parameters_of_a_path_item_into_its_operations() {
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({
                "paths": {"/a/{id}": {
                    "parameters": [
                        {"name": "id", "in": "path", "description": "shared"},
                        {"name": "id", "in": "query"},
                        {"$ref": "#/components/parameters/Trace"}
                    ],
                    "get": {"parameters": [{"name": "id", "in": "path", "description": "own"}]},
                    "put": {},
                    "post": {"parameters": "not a list"}
                }},
                "components": {"parameters": {"Trace": {"name": "trace", "in": "header"}}}
            }),
        )],
        &[
            ("core", HttpMethod::Get, "/a/{id}", AUTHENTICATED),
            ("core", HttpMethod::Put, "/a/{id}", AUTHENTICATED),
            ("core", HttpMethod::Post, "/a/{id}", AUTHENTICATED),
        ],
    );

    assert_eq!(
        assembled["paths"]["/a/{id}"]["get"]["parameters"],
        json!([
            {"name": "id", "in": "query"},
            {"$ref": "#/components/parameters/core.Trace"},
            {"name": "id", "in": "path", "description": "own"}
        ])
    );
    let shared = json!([
        {"name": "id", "in": "path", "description": "shared"},
        {"name": "id", "in": "query"},
        {"$ref": "#/components/parameters/core.Trace"}
    ]);
    assert_eq!(assembled["paths"]["/a/{id}"]["put"]["parameters"], shared);
    assert_eq!(assembled["paths"]["/a/{id}"]["post"]["parameters"], shared);
    assert_eq!(
        keys(&assembled["paths"]["/a/{id}"]["get"]),
        ["parameters", "tags", "security"]
    );
    assert_eq!(
        assembled["components"],
        json!({
            "parameters": {"core.Trace": {"name": "trace", "in": "header"}},
            "securitySchemes": security_schemes()
        })
    );
}

#[test]
fn keeps_the_parameters_of_an_operation_when_the_path_item_has_none() {
    let own = json!([{"name": "q", "in": "query"}, {"$ref": "#/x"}]);
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({"paths": {"/a": {"parameters": "not a list", "get": {"parameters": own}, "put": {}}}}),
        )],
        &[
            ("core", HttpMethod::Get, "/a", AUTHENTICATED),
            ("core", HttpMethod::Put, "/a", AUTHENTICATED),
        ],
    );

    assert_eq!(assembled["paths"]["/a"]["get"]["parameters"], own);
    assert_eq!(
        assembled["paths"]["/a"]["put"],
        json!({"tags": ["core"], "security": bearer()})
    );
}

#[test]
fn a_parameter_overrides_a_shared_one_only_with_the_same_name_and_location() {
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({"paths": {"/a": {
                "parameters": [
                    {"name": "x", "in": "query"},
                    {"name": "y", "in": "query"},
                    {"name": 1, "in": "query"},
                    {"name": "z"}
                ],
                "get": {"parameters": [{"name": "x", "in": "header"}, {"name": 1, "in": "query"}, {"name": "z"}]}
            }}}),
        )],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );

    assert_eq!(
        assembled["paths"]["/a"]["get"]["parameters"],
        json!([
            {"name": "x", "in": "query"},
            {"name": "y", "in": "query"},
            {"name": 1, "in": "query"},
            {"name": "z"},
            {"name": "x", "in": "header"},
            {"name": 1, "in": "query"},
            {"name": "z"}
        ])
    );
}

#[test]
fn keeps_a_parameter_that_is_not_an_object_without_overriding_or_being_overridden() {
    let assembled = assembled_json(
        vec![document(
            "core",
            json!({"paths": {"/a": {
                "parameters": ["shared", 1, {"name": "x", "in": "query"}],
                "get": {"parameters": ["own", {"name": "x", "in": "query", "required": true}]}
            }}}),
        )],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );

    assert_eq!(
        assembled["paths"]["/a"]["get"]["parameters"],
        json!([
            "shared",
            1,
            "own",
            {"name": "x", "in": "query", "required": true}
        ])
    );
}

#[test]
fn merges_the_reached_components_of_the_services_and_reports_unresolved_references() {
    let merged = assemble(
        vec![
            document(
                "core",
                json!({
                    "paths": {"/a": {"get": {
                        "parameters": [{"$ref": "#/components/schemas/Missing"}],
                        "responses": {
                            "200": {"$ref": "#/components/responses/R"},
                            "400": {"content": {"application/json": {
                                "schema": {"$ref": "#/components/schemas/A"}
                            }}}
                        }
                    }}},
                    "components": {
                        "schemas": {"A": {}},
                        "responses": {"R": {"description": "r"}},
                        "x-note": "not a map"
                    }
                }),
            ),
            document(
                "user",
                json!({
                    "paths": {"/b": {"get": {"responses": {"200": {"$ref": "#/components/responses/R"}}}}},
                    "components": {
                        "responses": {"R": {"description": "u", "headers": {"h": {"$ref": "#/components/headers/H"}}}},
                        "headers": {"H": {}}
                    }
                }),
            ),
        ],
        &[
            ("core", HttpMethod::Get, "/a", AUTHENTICATED),
            ("user", HttpMethod::Get, "/b", AUTHENTICATED),
        ],
    );
    let assembled = merged.document.into_json().unwrap();

    assert_eq!(
        assembled["components"],
        json!({
            "schemas": {"core.A": {}},
            "responses": {
                "core.R": {"description": "r"},
                "user.R": {"description": "u", "headers": {"h": {"$ref": "#/components/headers/user.H"}}}
            },
            "headers": {"user.H": {}},
            "securitySchemes": security_schemes()
        })
    );
    assert_eq!(
        keys(&assembled["components"]),
        ["schemas", "responses", "headers", "securitySchemes"]
    );
    assert_eq!(
        merged.unresolved_references,
        BTreeMap::from([(
            service("core"),
            BTreeSet::from(["#/components/schemas/Missing".to_owned()])
        )])
    );
}

#[rstest]
#[case::not_an_object(json!("text"))]
#[case::no_paths(json!({"openapi": "3.1.0"}))]
#[case::paths_not_an_object(json!({"paths": []}))]
fn a_document_without_a_path_map_contributes_nothing(#[case] json: Json) {
    let merged = assemble(
        vec![document("core", json)],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );
    let assembled = merged.document.into_json().unwrap();

    assert_eq!(assembled["tags"], json!([]));
    assert_eq!(assembled["paths"], json!({}));
}

fn only_core_get_a(json: Json) -> Json {
    assembled_json(
        vec![document("core", json)],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    )
}

#[test]
fn leaves_out_the_components_only_an_uncovered_operation_uses() {
    let assembled = only_core_get_a(json!({
        "paths": {
            "/a": {"get": {"responses": {"200": {"content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/Used"}
            }}}}}},
            "/admin": {"post": {
                "requestBody": {"$ref": "#/components/requestBodies/AdminBody"},
                "responses": {"200": {"$ref": "#/components/responses/AdminOnly"}}
            }}
        },
        "components": {
            "schemas": {"Secret": {"type": "object"}, "Used": {"type": "string"}},
            "requestBodies": {"AdminBody": {"content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/Secret"}
            }}}},
            "responses": {"AdminOnly": {"description": "admin"}},
            "examples": {"Unused": {"value": 1}}
        }
    }));

    assert_eq!(
        assembled["components"],
        json!({
            "schemas": {"core.Used": {"type": "string"}},
            "securitySchemes": security_schemes()
        })
    );
    assert_eq!(keys(&assembled["paths"]), ["/a"]);
}

#[test]
fn keeps_the_components_reached_transitively_in_their_input_order() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"get": {
            "parameters": [{"$ref": "#/components/parameters/P"}],
            "requestBody": {"$ref": "#/components/requestBodies/Body"},
            "responses": {"200": {"$ref": "#/components/responses/Ok"}}
        }}},
        "components": {
            "schemas": {
                "C": {"type": "integer"},
                "Unreached": {"type": "null"},
                "B": {"type": "array", "items": {"$ref": "#/components/schemas/C"}},
                "A": {"properties": {"b": {"$ref": "#/components/schemas/B"}}},
                "Q": {"type": "string"}
            },
            "parameters": {"P": {"name": "p", "in": "query", "schema": {"$ref": "#/components/schemas/Q/format"}}},
            "requestBodies": {"Body": {"content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/A"},
                "examples": {"e": {"$ref": "#/components/examples/E"}}
            }}}},
            "responses": {"Ok": {
                "description": "ok",
                "headers": {"h": {"$ref": "#/components/headers/H"}},
                "links": {"l": {"$ref": "#/components/links/L"}}
            }},
            "headers": {"H": {"schema": {"type": "string"}}},
            "links": {"L": {"operationId": "x"}},
            "examples": {"E": {"value": 1}}
        }
    }));

    assert_eq!(
        assembled["components"],
        json!({
            "schemas": {
                "core.C": {"type": "integer"},
                "core.B": {"type": "array", "items": {"$ref": "#/components/schemas/core.C"}},
                "core.A": {"properties": {"b": {"$ref": "#/components/schemas/core.B"}}},
                "core.Q": {"type": "string"}
            },
            "parameters": {"core.P": {"name": "p", "in": "query", "schema": {"$ref": "#/components/schemas/core.Q/format"}}},
            "requestBodies": {"core.Body": {"content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/core.A"},
                "examples": {"e": {"$ref": "#/components/examples/core.E"}}
            }}}},
            "responses": {"core.Ok": {
                "description": "ok",
                "headers": {"h": {"$ref": "#/components/headers/core.H"}},
                "links": {"l": {"$ref": "#/components/links/core.L"}}
            }},
            "headers": {"core.H": {"schema": {"type": "string"}}},
            "links": {"core.L": {"operationId": "x"}},
            "examples": {"core.E": {"value": 1}},
            "securitySchemes": security_schemes()
        })
    );
    assert_eq!(
        keys(&assembled["components"]),
        [
            "schemas",
            "parameters",
            "requestBodies",
            "responses",
            "headers",
            "links",
            "examples",
            "securitySchemes"
        ]
    );
    assert_eq!(
        keys(&assembled["components"]["schemas"]),
        ["core.C", "core.B", "core.A", "core.Q"]
    );
}

#[test]
fn a_reference_cycle_between_components_ends() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"get": {"responses": {"200": {"content": {"application/json": {
            "schema": {"$ref": "#/components/schemas/A"}
        }}}}}}},
        "components": {"schemas": {
            "A": {"properties": {"b": {"$ref": "#/components/schemas/B"}}},
            "B": {"properties": {"a": {"$ref": "#/components/schemas/A"}, "s": {"$ref": "#/components/schemas/S"}}},
            "S": {"items": {"$ref": "#/components/schemas/S"}}
        }}
    }));

    assert_eq!(
        assembled["components"]["schemas"],
        json!({
            "core.A": {"properties": {"b": {"$ref": "#/components/schemas/core.B"}}},
            "core.B": {"properties": {
                "a": {"$ref": "#/components/schemas/core.A"},
                "s": {"$ref": "#/components/schemas/core.S"}
            }},
            "core.S": {"items": {"$ref": "#/components/schemas/core.S"}}
        })
    );
}

#[test]
fn drops_path_items_callbacks_unknown_component_kinds_and_webhooks() {
    let merged = assemble(
        vec![document(
            "core",
            json!({
                "openapi": "3.1.0",
                "webhooks": {"hook": {"post": {"operationId": "hook"}}},
                "paths": {"/a": {"get": {
                    "callbacks": {"cb": {"$ref": "#/components/callbacks/Cb"}},
                    "x-item": {"$ref": "#/components/pathItems/Item"},
                    "x-other": {"$ref": "#/components/x-custom/X"},
                    "x-mixed": {"$ref": "#/components/securitySchemes/S"},
                    "x-kind": {"$ref": "#/components/schemas"},
                    "x-elsewhere": {"$ref": "#/paths/~1b"},
                    "responses": {"200": {"$ref": "#/components/responses/Ok"}}
                }}},
                "components": {
                    "pathItems": {"Item": {"post": {"requestBody": {"content": {"application/json": {
                        "schema": {"$ref": "#/components/schemas/FromItem"}
                    }}}}}},
                    "callbacks": {"Cb": {"{$request.body#/url}": {"post": {"responses": {
                        "200": {"$ref": "#/components/responses/FromCallback"}
                    }}}}},
                    "x-custom": {"X": {"$ref": "#/components/schemas/FromCustom"}},
                    "securitySchemes": {"S": {"type": "apiKey"}},
                    "schemas": {
                        "FromItem": {},
                        "FromCustom": {},
                        "Kept": {}
                    },
                    "responses": {
                        "Ok": {"description": "ok", "content": {"application/json": {
                            "schema": {"$ref": "#/components/schemas/Kept"}
                        }}},
                        "FromCallback": {"description": "cb"}
                    }
                }
            }),
        )],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );
    let assembled = merged.document.into_json().unwrap();

    assert_eq!(
        assembled["components"],
        json!({
            "schemas": {"core.Kept": {}},
            "responses": {"core.Ok": {"description": "ok", "content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/core.Kept"}
            }}}},
            "securitySchemes": security_schemes()
        })
    );
    assert_eq!(
        keys(&assembled),
        ["openapi", "info", "servers", "tags", "paths", "components"]
    );
}

#[test]
fn keeps_the_reached_targets_of_a_discriminator_mapping() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"get": {"responses": {"200": {"content": {"application/json": {
            "schema": {"$ref": "#/components/schemas/Pet"}
        }}}}}}},
        "components": {"schemas": {
            "Pet": {"discriminator": {"propertyName": "kind", "mapping": {
                "cat": "#/components/schemas/Cat",
                "dog": "Dog",
                "fish": 1
            }}},
            "Cat": {},
            "Dog": {},
            "Bird": {},
            "Unmapped": {"discriminator": {"propertyName": "kind", "mapping": {"bird": "Bird"}}},
            "Odd": {"discriminator": {"propertyName": "kind", "mapping": "not a map"}}
        }}
    }));

    assert_eq!(
        assembled["components"]["schemas"],
        json!({
            "core.Pet": {"discriminator": {"propertyName": "kind", "mapping": {
                "cat": "#/components/schemas/core.Cat",
                "dog": "core.Dog",
                "fish": 1
            }}},
            "core.Cat": {},
            "core.Dog": {}
        })
    );
}

#[test]
fn a_discriminator_without_a_mapping_map_reaches_nothing() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"get": {"responses": {"200": {"content": {"application/json": {
            "schema": {"discriminator": {"propertyName": "kind", "mapping": "Cat"}}
        }}}}}}},
        "components": {"schemas": {"Cat": {}}}
    }));

    assert_eq!(
        assembled["components"],
        json!({"securitySchemes": security_schemes()})
    );
}

#[test]
fn a_reference_into_a_missing_or_non_map_component_kind_reaches_nothing() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"get": {
            "requestBody": {"$ref": "#/components/requestBodies/Body"},
            "responses": {
                "200": {"$ref": "#/components/responses/Ok"},
                "400": {"content": {"application/json": {
                    "examples": {"e": {"$ref": "#/components/examples/E"}}
                }}}
            }
        }}},
        "components": {"responses": "not a map", "requestBodies": ["Body"], "schemas": {"S": {}}}
    }));

    assert_eq!(
        assembled["components"],
        json!({"securitySchemes": security_schemes()})
    );
}

#[test]
fn exposes_its_host() {
    let host = RouteHost::new("api.example").unwrap();

    assert_eq!(MergedDocumentAssembler::new(host.clone()).host(), &host);
}

fn unresolved(service_name: &str, references: &[&str]) -> BTreeMap<ServiceName, BTreeSet<String>> {
    BTreeMap::from([(
        service(service_name),
        references
            .iter()
            .map(|&reference| reference.to_owned())
            .collect(),
    )])
}

#[test]
fn resolves_a_path_item_given_as_a_local_reference_into_its_operations_and_components() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"$ref": "#/components/pathItems/A"}},
        "components": {
            "pathItems": {"A": {
                "parameters": [{"name": "id", "in": "query"}],
                "get": {"responses": {"200": {"content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Used"}
                }}}}},
                "post": {"responses": {}}
            }},
            "schemas": {"Used": {}, "Unused": {}}
        }
    }));

    assert_eq!(
        assembled["paths"],
        json!({"/a": {"get": {
            "parameters": [{"name": "id", "in": "query"}],
            "responses": {"200": {"content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/core.Used"}
            }}}},
            "tags": ["core"],
            "security": bearer()
        }}})
    );
    assert_eq!(
        assembled["components"],
        json!({"schemas": {"core.Used": {}}, "securitySchemes": security_schemes()})
    );
}

#[test]
fn a_reference_chain_of_path_items_resolves_and_the_members_beside_a_reference_win() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {
            "$ref": "#/components/pathItems/First",
            "get": {"operationId": "own"}
        }},
        "components": {"pathItems": {
            "First": {"$ref": "#/components/pathItems/Second", "get": {"operationId": "first"}},
            "Second": {"get": {"operationId": "second"}, "put": {"operationId": "put"}}
        }}
    }));

    assert_eq!(assembled["paths"]["/a"]["get"]["operationId"], json!("own"));
    assert_eq!(keys(&assembled["paths"]["/a"]), ["get"]);
}

#[test]
fn a_chained_path_item_keeps_the_member_of_its_first_reference_over_the_next() {
    let assembled = only_core_get_a(json!({
        "paths": {"/a": {"$ref": "#/components/pathItems/First"}},
        "components": {"pathItems": {
            "First": {"$ref": "#/components/pathItems/Second", "get": {"operationId": "first"}},
            "Second": {"get": {"operationId": "second"}}
        }}
    }));

    assert_eq!(
        assembled["paths"]["/a"]["get"]["operationId"],
        json!("first")
    );
}

#[rstest]
#[case::missing_target(
    json!({"/a": {"$ref": "#/components/pathItems/Missing"}}),
    "#/components/pathItems/Missing"
)]
#[case::external(
    json!({"/a": {"$ref": "other.yaml#/A"}}),
    "other.yaml#/A"
)]
#[case::inside_the_document(
    json!({"/a": {"$ref": "#/paths/~1b"}, "/b": {"get": {}}}),
    "#/paths/~1b"
)]
#[case::other_component_kind(
    json!({"/a": {"$ref": "#/components/schemas/A"}}),
    "#/components/schemas/core.A"
)]
#[case::target_not_a_map(
    json!({"/a": {"$ref": "#/components/pathItems/Text"}}),
    "#/components/pathItems/core.Text"
)]
#[case::circle(
    json!({"/a": {"$ref": "#/components/pathItems/Loop"}}),
    "#/components/pathItems/core.Loop"
)]
fn a_path_item_reference_that_cannot_be_resolved_is_reported_even_when_nothing_else_is_included(
    #[case] paths: Json,
    #[case] reference: &str,
) {
    let merged = assemble(
        vec![document(
            "core",
            json!({
                "paths": paths,
                "components": {
                    "schemas": {"A": {}},
                    "pathItems": {
                        "Text": "text",
                        "Loop": {"$ref": "#/components/pathItems/Loop"}
                    }
                }
            }),
        )],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );

    assert_eq!(
        merged.unresolved_references,
        unresolved("core", &[reference])
    );
    let assembled = merged.document.into_json().unwrap();
    assert_eq!(assembled["paths"], json!({}));
    assert_eq!(assembled["tags"], json!([]));
}

#[test]
fn a_two_step_circle_of_path_items_ends_and_is_reported() {
    let merged = assemble(
        vec![document(
            "core",
            json!({
                "paths": {"/a": {"$ref": "#/components/pathItems/One"}},
                "components": {"pathItems": {
                    "One": {"$ref": "#/components/pathItems/Two"},
                    "Two": {"$ref": "#/components/pathItems/One"}
                }}
            }),
        )],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );

    assert_eq!(
        merged.unresolved_references,
        unresolved("core", &["#/components/pathItems/core.One"])
    );
}

#[test]
fn a_dropped_path_item_reference_is_reported_beside_the_operations_that_are_included() {
    let merged = assemble(
        vec![document(
            "core",
            json!({
                "paths": {
                    "/a": {"get": {"responses": {"200": {"$ref": "#/components/responses/Gone"}}}},
                    "/b": {"$ref": "#/components/pathItems/Missing", "get": {"operationId": "b"}}
                },
                "components": {}
            }),
        )],
        &[
            ("core", HttpMethod::Get, "/a", AUTHENTICATED),
            ("core", HttpMethod::Get, "/b", AUTHENTICATED),
        ],
    );

    assert_eq!(
        merged.unresolved_references,
        unresolved(
            "core",
            &[
                "#/components/pathItems/Missing",
                "#/components/responses/Gone"
            ]
        )
    );
    let assembled = merged.document.into_json().unwrap();
    assert_eq!(assembled["paths"]["/b"]["get"]["operationId"], json!("b"));
}

#[test]
fn a_reference_that_is_no_string_is_ignored_and_the_path_item_keeps_its_operations() {
    let assembled =
        only_core_get_a(json!({"paths": {"/a": {"$ref": 1, "get": {"operationId": "a"}}}}));

    assert_eq!(assembled["paths"]["/a"]["get"]["operationId"], json!("a"));
}

#[test]
fn a_path_item_that_is_no_object_contributes_nothing_and_is_not_reported() {
    let merged = assemble(
        vec![document("core", json!({"paths": {"/a": "text"}}))],
        &[("core", HttpMethod::Get, "/a", AUTHENTICATED)],
    );

    assert_eq!(merged.unresolved_references, BTreeMap::new());
    assert_eq!(merged.document.into_json().unwrap()["paths"], json!({}));
}

#[test]
fn a_component_kind_that_is_not_a_map_is_dropped() {
    let mut parts = Parts::default();
    let components =
        Value::from_json(json!({"schemas": {"S": {}}, "responses": "not a map"})).unwrap();
    let Value::Object(components) = components else {
        panic!("the fixture is a map");
    };

    parts.add_components(components);

    let kinds: Vec<&str> = parts
        .components
        .keys()
        .map(async_graphql::Name::as_str)
        .collect();
    assert_eq!(kinds, ["schemas"]);
}
