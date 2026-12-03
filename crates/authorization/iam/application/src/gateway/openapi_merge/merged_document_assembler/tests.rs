use std::collections::{BTreeMap, BTreeSet};

use async_graphql::Value;
use iam_domain::{HttpMethod, RouteHost, ServiceName};
use rstest::rstest;
use serde_json::{Value as Json, json};

use super::{MergedDocument, MergedDocumentAssembler, OperationAccess, ServiceDocument};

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
            "/users": {"get": {"operationId": "listUsers", "tags": ["Users", "Admin"], "responses": {}}},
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
                        "responses": {},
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
                json!({"paths": {"/items": {"get": {"operationId": "b"}}}}),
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
fn merges_every_component_kind_of_the_services_and_reports_unresolved_references() {
    let merged = assemble(
        vec![
            document(
                "core",
                json!({
                    "paths": {"/a": {"get": {"$ref": "#/components/schemas/Missing"}}},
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
                    "paths": {"/b": {"get": {}}},
                    "components": {"responses": {"R": {"description": "u"}}, "headers": {"H": {}}}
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
            "responses": {"core.R": {"description": "r"}, "user.R": {"description": "u"}},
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

#[test]
fn exposes_its_host() {
    let host = RouteHost::new("api.example").unwrap();

    assert_eq!(MergedDocumentAssembler::new(host.clone()).host(), &host);
}
