use iam_domain::OpenApiDocumentParser as _;
use rstest::rstest;
use serde_json::{Value, json};

use super::*;
use crate::graphql::schema::sdl as graphql_sdl;

fn json_document() -> Value {
    serde_json::to_value(document()).unwrap()
}

/// The statuses an IAM operation documents when it itself documents `statuses`: those and the
/// problem responses of every IAM operation, sorted like the keys of a document.
fn with_problem_statuses<'a>(statuses: &[&'a str]) -> Vec<&'a str> {
    let mut all = statuses.to_vec();
    for status in ["400", "401", "403", "413", "415", "422", "default"] {
        if !all.contains(&status) {
            all.push(status);
        }
    }
    all.sort_unstable();
    all
}

#[rstest]
#[case(
    "/api/health",
    "get",
    "api_health_get",
    "HealthCheck",
    ("Checks the health of the service.", "Returns 204 when the database, the cache and the access log store respond. Kafka is not checked: changes wait in the outbox. Returns a 500 problem document that lists every failing dependency otherwise.", "204 500 default")
)]
#[case(
    "/api/example_api_resources",
    "get",
    "api_example_api_resources_get",
    "ExampleApiResource",
    ("Retrieves the collection of ExampleApiResource resources.", "Returns one page of resources, newest first.", "200 400 422 default")
)]
#[case(
    "/api/example_api_resources",
    "post",
    "api_example_api_resources_post",
    "ExampleApiResource",
    ("Creates an ExampleApiResource resource.", "Validates the input, stores the resource and returns it.", "201 400 413 415 422 default")
)]
#[case(
    "/api/example_api_resources/{id}",
    "get",
    "api_example_api_resources_id_get",
    "ExampleApiResource",
    ("Retrieves an ExampleApiResource resource.", "Returns the resource identified by id.", "200 400 404 default")
)]
fn documents_every_operation(
    #[case] path: &str,
    #[case] method: &str,
    #[case] operation_id: &str,
    #[case] tag: &str,
    #[case] texts: (&str, &str, &str),
) {
    let (summary, description, statuses) = texts;
    let json = json_document();
    let operation = &json["paths"][path][method];

    assert_eq!(operation["operationId"], operation_id);
    assert_eq!(operation["tags"], json!([tag]));
    assert_eq!(operation["summary"], summary);
    assert_eq!(operation["description"], description);
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(documented, statuses.split(' ').collect::<Vec<_>>());
    assert_eq!(
        operation["responses"]["default"]["description"],
        "Problem response."
    );
    assert_eq!(
        operation["responses"]["default"]["content"]["application/problem+json"]["schema"]["$ref"],
        "#/components/schemas/Problem"
    );
}

#[test]
fn documents_exactly_the_twenty_four_operations() {
    let json = json_document();
    let mut operations = Vec::new();
    for (path, item) in json["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            operations.push(format!("{method} {path}"));
        }
    }

    assert_eq!(
        operations,
        [
            "get /api/access-decisions",
            "get /api/access-decisions/{id}",
            "post /api/access-validations",
            "post /api/access-validations/batch",
            "get /api/bulk-operations",
            "get /api/bulk-operations/{id}",
            "get /api/example_api_resources",
            "post /api/example_api_resources",
            "get /api/example_api_resources/{id}",
            "post /api/global-token-cutoffs",
            "get /api/global-token-cutoffs/current",
            "get /api/graphql-permissions",
            "get /api/graphql-permissions/{id}",
            "get /api/graphql-specs",
            "post /api/graphql-specs",
            "get /api/graphql-specs/{id}",
            "get /api/graphql-specs/{id}/diff",
            "post /api/graphql-specs/{id}/permissions",
            "post /api/graphql-specs/{id}/retirement",
            "get /api/health",
            "get /api/openapi-specs",
            "post /api/openapi-specs",
            "get /api/openapi-specs/{id}",
            "get /api/openapi-specs/{id}/diff",
            "post /api/openapi-specs/{id}/permissions",
            "post /api/openapi-specs/{id}/retirement",
            "post /api/policy-resyncs",
            "get /api/policy-status",
            "get /api/policy-versions/{version}/propagation",
            "get /api/rate-policies",
            "post /api/rate-policies",
            "get /api/rate-policies/{id}",
            "delete /api/rate-policies/{id}",
            "patch /api/rate-policies/{id}",
            "get /api/rest-permissions",
            "get /api/rest-permissions/{id}",
            "get /api/roles",
            "post /api/roles",
            "get /api/roles/{id}",
            "delete /api/roles/{id}",
            "patch /api/roles/{id}",
            "get /api/roles/{id}/permissions",
            "put /api/roles/{id}/permissions",
            "get /api/route-configurations/{host}",
            "put /api/route-configurations/{host}",
            "get /api/routes",
            "post /api/routes",
            "get /api/routes/{id}",
            "delete /api/routes/{id}",
            "patch /api/routes/{id}",
            "get /api/security-audit-events",
            "get /api/security-audit-events/chain-verification",
            "get /api/security-audit-events/{id}",
            "get /api/session-revocations",
            "post /api/session-revocations",
            "get /api/session-revocations/{id}",
            "get /api/subgraphs",
            "put /api/subgraphs/{service}",
            "delete /api/subgraphs/{service}",
            "post /api/token-resolutions",
            "get /api/trusted-documents",
            "put /api/trusted-documents/{hash}",
            "delete /api/trusted-documents/{hash}",
            "get /api/upstreams",
            "post /api/upstreams",
            "get /api/upstreams/{id}",
            "delete /api/upstreams/{id}",
            "patch /api/upstreams/{id}",
            "get /api/user-roles",
            "post /api/user-roles",
            "get /api/user-roles/{id}",
            "delete /api/user-roles/{id}",
            "patch /api/user-roles/{id}",
            "get /api/users/{userId}/role-permissions",
            "get /api/users/{userId}/token-cutoff",
        ]
    );
}

#[test]
fn leaves_the_liveness_route_and_the_docs_routes_out() {
    let json = json_document();
    let paths = json["paths"].as_object().unwrap();

    assert!(!paths.contains_key("/ping"));
    assert!(paths.keys().all(|path| !path.starts_with("/api/docs")));
    assert!(!paths.contains_key("/api/graphql"));
}

#[test]
fn carries_the_service_identity_and_the_contract_version() {
    let info = &json_document()["info"];

    assert_eq!(json_document()["openapi"], "3.1.0");
    assert_eq!(
        info["title"],
        concat!(env!("CARGO_PKG_DESCRIPTION"), " API")
    );
    assert_eq!(
        info["description"],
        format!(
            "This API provides endpoints to manage {} data within VilnaCRM.",
            env!("CARGO_PKG_DESCRIPTION")
        )
    );
    assert_eq!(info["version"], "2.0.0");
    assert_eq!(info["version"], API_VERSION);
    assert_eq!(
        info["contact"],
        json!({
            "name": "VilnaCRM Support",
            "url": env!("CARGO_PKG_REPOSITORY"),
            "email": "support@vilnacrm.com",
        })
    );
    assert_eq!(
        info["license"],
        json!({
            "name": "CC0-1.0",
            "url": "https://creativecommons.org/publicdomain/zero/1.0/",
        })
    );
}

#[test]
fn the_identity_comes_from_the_package_manifest_and_is_never_empty() {
    assert_ne!(env!("CARGO_PKG_DESCRIPTION"), "");
    assert!(env!("CARGO_PKG_REPOSITORY").starts_with("https://"));
}

#[test]
fn documents_the_token_resolution_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let operation = &json["paths"]["/api/token-resolutions"]["post"];

    assert_eq!(operation["operationId"], "api_token_resolutions_post");
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "200", "400", "401", "403", "413", "415", "422", "503", "default"
        ]
    );
    for status in ["400", "401", "403", "413", "415", "422", "default"] {
        assert_eq!(
            operation["responses"][status]["content"]["application/problem+json"]["schema"]["$ref"],
            "#/components/schemas/Problem",
            "{status}"
        );
    }
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/TokenResolution"
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/TokenResolutionRequest"
    );
}

#[test]
fn documents_the_role_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/roles",
            "post",
            "api_roles_post",
            [
                "201", "202", "400", "401", "409", "413", "415", "422", "default",
            ]
            .as_slice(),
        ),
        (
            "/api/roles",
            "get",
            "api_roles_get",
            ["200", "400", "401", "422", "default"].as_slice(),
        ),
        (
            "/api/roles/{id}",
            "get",
            "api_roles_id_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
        ),
        (
            "/api/roles/{id}",
            "patch",
            "api_roles_id_patch",
            [
                "200", "202", "400", "401", "403", "404", "409", "412", "413", "415", "422", "428",
                "default",
            ]
            .as_slice(),
        ),
        (
            "/api/roles/{id}",
            "delete",
            "api_roles_id_delete",
            [
                "200", "202", "400", "401", "403", "404", "409", "412", "422", "428", "default",
            ]
            .as_slice(),
        ),
    ];

    for (path, method, operation_id, statuses) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        for status in statuses.iter().filter(|status| !status.starts_with('2')) {
            assert_eq!(
                operation["responses"][status]["content"]["application/problem+json"]["schema"]["$ref"],
                "#/components/schemas/Problem",
                "{operation_id} {status}"
            );
        }
    }
}

#[test]
fn the_role_deletion_documents_its_headers_and_the_revoked_assignments() {
    let json = json_document();
    let operation = &json["paths"]["/api/roles/{id}"]["delete"];

    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/DeletedRole"
    );
    assert!(operation["responses"]["200"]["headers"]["etag"].is_object());
    assert!(operation["responses"]["200"]["headers"]["iam-policy-version"].is_object());
    let names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    assert_eq!(names, ["id", "If-Match", "Idempotency-Key", "Prefer"]);
    let schema = &json["components"]["schemas"]["DeletedRole"];
    assert_eq!(schema["required"], json!(["id", "revokedAssignments"]));
    assert_eq!(schema["properties"]["revokedAssignments"]["minimum"], 0);
}

#[test]
fn documents_the_rate_policy_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/rate-policies",
            "post",
            "api_rate_policies_post",
            [
                "201", "202", "400", "401", "409", "413", "415", "422", "default",
            ]
            .as_slice(),
        ),
        (
            "/api/rate-policies",
            "get",
            "api_rate_policies_get",
            ["200", "400", "401", "422", "default"].as_slice(),
        ),
        (
            "/api/rate-policies/{id}",
            "get",
            "api_rate_policies_id_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
        ),
        (
            "/api/rate-policies/{id}",
            "patch",
            "api_rate_policies_id_patch",
            [
                "200", "202", "400", "401", "404", "409", "412", "413", "415", "422", "428",
                "default",
            ]
            .as_slice(),
        ),
        (
            "/api/rate-policies/{id}",
            "delete",
            "api_rate_policies_id_delete",
            [
                "200", "202", "400", "401", "404", "409", "412", "422", "428", "default",
            ]
            .as_slice(),
        ),
    ];

    for (path, method, operation_id, statuses) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        for status in statuses.iter().filter(|status| !status.starts_with('2')) {
            assert_eq!(
                operation["responses"][status]["content"]["application/problem+json"]["schema"]["$ref"],
                "#/components/schemas/Problem",
                "{operation_id} {status}"
            );
        }
    }
}

#[test]
fn documents_the_trusted_document_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/trusted-documents",
            "get",
            "api_trusted_documents_get",
            ["200", "400", "401", "422", "default"].as_slice(),
        ),
        (
            "/api/trusted-documents/{hash}",
            "put",
            "api_trusted_documents_hash_put",
            [
                "200", "201", "400", "401", "409", "413", "415", "422", "default",
            ]
            .as_slice(),
        ),
        (
            "/api/trusted-documents/{hash}",
            "delete",
            "api_trusted_documents_hash_delete",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
        ),
    ];

    for (path, method, operation_id, statuses) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
    }
    let schemas = &json["components"]["schemas"];
    assert_eq!(
        schemas["RegisterTrustedDocumentRequest"]["required"],
        json!(["document", "clientName"])
    );
    assert_eq!(
        schemas["RegisterTrustedDocumentRequest"]["additionalProperties"],
        false
    );
}

#[test]
fn documents_the_subgraph_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/subgraphs",
            "get",
            "api_subgraphs_get",
            ["200", "400", "401", "422", "default"].as_slice(),
        ),
        (
            "/api/subgraphs/{service}",
            "put",
            "api_subgraphs_service_put",
            ["200", "400", "401", "409", "413", "415", "422", "default"].as_slice(),
        ),
        (
            "/api/subgraphs/{service}",
            "delete",
            "api_subgraphs_service_delete",
            ["200", "400", "401", "404", "409", "422", "default"].as_slice(),
        ),
    ];

    for (path, method, operation_id, statuses) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
    }
    let schemas = &json["components"]["schemas"];
    assert_eq!(
        schemas["RegisterSubgraphRequest"]["required"],
        json!(["routingUrl"])
    );
    assert_eq!(
        schemas["RegisterSubgraphRequest"]["additionalProperties"],
        false
    );
}

#[test]
fn the_rate_policy_schemas_name_the_members_of_fr_64() {
    let json = json_document();
    let schemas = &json["components"]["schemas"];

    assert_eq!(
        schemas["CreateRatePolicyRequest"]["required"],
        json!(["name", "key", "limit", "periodMs", "burst", "fallback"])
    );
    let response = &schemas["RatePolicy"]["properties"];
    for member in [
        "id",
        "name",
        "key",
        "limit",
        "periodMs",
        "burst",
        "fallback",
        "version",
        "createdAt",
        "updatedAt",
    ] {
        assert!(response[member].is_object(), "{member}");
    }
    assert_eq!(
        schemas["DeletedRatePolicy"]["required"],
        json!(["id", "version"])
    );
    let delete = &json["paths"]["/api/rate-policies/{id}"]["delete"];
    assert_eq!(
        delete["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/DeletedRatePolicy"
    );
    assert!(delete["responses"]["200"]["headers"]["iam-policy-version"].is_object());
}

#[test]
fn documents_the_graphql_specification_upload_with_its_statuses_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/graphql-specs"]["post"];

    assert_eq!(operation["operationId"], "api_graphql_specs_post");
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "200", "201", "400", "401", "403", "409", "413", "415", "422", "default"
        ]
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/LoadGraphQlSpecRequest"
    );
    for status in ["200", "201"] {
        assert_eq!(
            operation["responses"][status]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/GraphQlSpec",
            "{status}"
        );
        assert!(operation["responses"][status]["headers"]["location"].is_object());
    }
}

#[test]
fn documents_the_openapi_specification_upload_with_its_statuses_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/openapi-specs"]["post"];

    assert_eq!(operation["operationId"], "api_openapi_specs_post");
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "200", "201", "400", "401", "403", "409", "413", "415", "422", "default"
        ]
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/LoadOpenApiSpecRequest"
    );
    for status in ["200", "201"] {
        assert_eq!(
            operation["responses"][status]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/OpenApiSpec",
            "{status}"
        );
        assert!(operation["responses"][status]["headers"]["location"].is_object());
    }
    let request = &json["components"]["schemas"]["LoadOpenApiSpecRequest"];
    assert_eq!(request["additionalProperties"], false);
    assert_eq!(request["required"], json!(["service", "document"]));
}

#[test]
fn documents_the_graphql_specification_reads_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/graphql-specs",
            "api_graphql_specs_get",
            ["200", "400", "401", "422", "default"].as_slice(),
            "#/components/schemas/GraphQlSpecPage",
        ),
        (
            "/api/graphql-specs/{id}",
            "api_graphql_specs_id_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
            "#/components/schemas/GraphQlSpecSummary",
        ),
        (
            "/api/graphql-specs/{id}/diff",
            "api_graphql_specs_id_diff_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
            "#/components/schemas/GraphQlSpecDiff",
        ),
    ];

    for (path, operation_id, statuses, schema) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"], schema,
            "{operation_id}"
        );
    }
}

#[test]
fn documents_the_graphql_permission_reads_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/graphql-permissions",
            "api_graphql_permissions_get",
            ["200", "400", "401", "422", "default"].as_slice(),
            "#/components/schemas/GraphQlPermissionPage",
        ),
        (
            "/api/graphql-permissions/{id}",
            "api_graphql_permissions_id_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
            "#/components/schemas/GraphQlPermission",
        ),
    ];

    for (path, operation_id, statuses, schema) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"], schema,
            "{operation_id}"
        );
    }
    let mut names: Vec<&str> = json["paths"]["/api/graphql-permissions"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "active",
            "after",
            "keyPrefix",
            "limit",
            "sensitive",
            "service",
            "type"
        ]
    );
}

#[test]
fn documents_the_rest_permission_reads_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/rest-permissions",
            "api_rest_permissions_get",
            ["200", "400", "401", "422", "default"].as_slice(),
            "#/components/schemas/RestPermissionPage",
        ),
        (
            "/api/rest-permissions/{id}",
            "api_rest_permissions_id_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
            "#/components/schemas/RestPermission",
        ),
    ];

    for (path, operation_id, statuses, schema) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"], schema,
            "{operation_id}"
        );
    }
    let mut names: Vec<&str> = json["paths"]["/api/rest-permissions"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "active",
            "after",
            "limit",
            "method",
            "sensitive",
            "service",
            "templatePrefix"
        ]
    );
}

#[test]
fn the_graphql_activation_documents_its_responses_headers_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/graphql-specs/{id}/permissions"]["post"];

    assert_eq!(
        operation["operationId"],
        "api_graphql_specs_id_permissions_post"
    );
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "200", "201", "400", "401", "403", "404", "409", "413", "415", "422", "default"
        ]
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CreateGraphQlPermissionsRequest"
    );
    for status in ["200", "201"] {
        assert_eq!(
            operation["responses"][status]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/GraphQlPermissionsActivation",
            "{status}"
        );
        assert!(operation["responses"][status]["headers"]["iam-policy-version"].is_object());
    }
    let names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    assert_eq!(names, ["id", "Idempotency-Key", "Prefer"]);
    let request = &json["components"]["schemas"]["CreateGraphQlPermissionsRequest"];
    assert_eq!(request["additionalProperties"], false);
    assert!(request["properties"]["renames"].is_object());
}

#[test]
fn the_rest_activation_documents_its_responses_headers_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/openapi-specs/{id}/permissions"]["post"];

    assert_eq!(
        operation["operationId"],
        "api_openapi_specs_id_permissions_post"
    );
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "200", "201", "400", "401", "403", "404", "409", "413", "415", "422", "default"
        ]
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CreateRestPermissionsRequest"
    );
    for status in ["200", "201"] {
        assert_eq!(
            operation["responses"][status]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/RestPermissionsActivation",
            "{status}"
        );
        assert!(operation["responses"][status]["headers"]["iam-policy-version"].is_object());
    }
    let names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    assert_eq!(names, ["id", "Idempotency-Key", "Prefer"]);
    let request = &json["components"]["schemas"]["CreateRestPermissionsRequest"];
    assert_eq!(request["additionalProperties"], false);
    assert!(request["properties"]["renames"].is_object());
}

#[rstest]
#[case::graphql(
    "/api/graphql-specs/{id}/retirement",
    "api_graphql_specs_id_retirement_post"
)]
#[case::openapi(
    "/api/openapi-specs/{id}/retirement",
    "api_openapi_specs_id_retirement_post"
)]
fn the_retirements_document_their_responses_headers_and_schemas(
    #[case] path: &str,
    #[case] operation_id: &str,
) {
    let json = json_document();
    let operation = &json["paths"][path]["post"];

    assert_eq!(operation["operationId"], operation_id);
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "200", "400", "401", "403", "404", "409", "413", "415", "422", "default"
        ]
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/RetireSpecRequest"
    );
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/SpecRetirement"
    );
    assert!(operation["responses"]["200"]["headers"]["iam-policy-version"].is_object());
    let names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    assert_eq!(names, ["id", "Idempotency-Key", "Prefer"]);
    let request = &json["components"]["schemas"]["RetireSpecRequest"];
    assert_eq!(request["additionalProperties"], false);
    assert!(request["properties"]["confirmOrphans"].is_object());
    let response = &json["components"]["schemas"]["SpecRetirement"];
    assert!(response["properties"]["policyVersion"].is_object());
}

#[test]
fn the_policy_resync_documents_its_responses_headers_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/policy-resyncs"]["post"];

    assert_eq!(operation["operationId"], "api_policy_resyncs_post");
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        [
            "202", "400", "401", "403", "409", "413", "415", "422", "default"
        ]
    );
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/ResyncPolicyRequest"
    );
    assert_eq!(
        operation["responses"]["202"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/BulkOperation"
    );
    assert!(operation["responses"]["202"]["headers"]["location"].is_object());
    let names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    assert_eq!(names, ["Idempotency-Key"]);
    let request = &json["components"]["schemas"]["ResyncPolicyRequest"];
    assert_eq!(request["additionalProperties"], false);
    assert_eq!(request["properties"]["reason"]["minLength"], 1);
    assert_eq!(request["properties"]["reason"]["maxLength"], 500);
}

#[test]
fn the_revocation_writes_document_their_responses_headers_and_schemas() {
    let json = json_document();

    for (path, operation_id, request) in [
        (
            "/api/session-revocations",
            "api_session_revocations_post",
            "RevokeSessionsRequest",
        ),
        (
            "/api/global-token-cutoffs",
            "api_global_token_cutoffs_post",
            "SetGlobalTokenCutoffRequest",
        ),
    ] {
        let operation = &json["paths"][path]["post"];

        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]));
        assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            [
                "201", "202", "400", "401", "403", "413", "415", "422", "default"
            ]
        );
        assert_eq!(
            operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
            format!("#/components/schemas/{request}")
        );
        assert_eq!(
            operation["responses"]["201"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/RevocationResult"
        );
        assert!(operation["responses"]["201"]["headers"]["iam-policy-version"].is_object());
        assert!(operation["responses"]["202"]["headers"]["iam-propagation-status"].is_object());
        let names: Vec<&str> = operation["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|parameter| parameter["name"].as_str())
            .collect();
        assert_eq!(names, ["Idempotency-Key", "Prefer"]);
    }
    let request = &json["components"]["schemas"]["RevokeSessionsRequest"];
    assert_eq!(request["additionalProperties"], false);
    assert_eq!(request["properties"]["sessionIds"]["maxItems"], 100);
    assert!(
        json["components"]["schemas"]["RevocationResult"]["properties"]["policyVersion"]
            .is_object()
    );
}

#[test]
fn there_is_no_cache_flush_operation_in_the_contract() {
    let json = json_document();

    assert!(
        json["paths"]
            .as_object()
            .unwrap()
            .keys()
            .all(|path| !path.contains("flush"))
    );
    assert!(json["paths"]["/api/authorization-cache/flushes"].is_null());
}

#[test]
fn the_graphql_specification_reads_document_their_query_parameters() {
    let json = json_document();
    let names = |path: &str| -> Vec<String> {
        let mut names: Vec<String> = json["paths"][path]["get"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|parameter| parameter["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort_unstable();
        names
    };

    assert_eq!(
        names("/api/graphql-specs"),
        ["after", "includeSdl", "limit", "service", "status"]
    );
    assert_eq!(names("/api/graphql-specs/{id}"), ["id", "includeSdl"]);
    assert_eq!(names("/api/graphql-specs/{id}/diff"), ["id"]);
}

#[test]
fn the_role_creation_documents_its_request_headers_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/roles"]["post"];

    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CreateRoleRequest"
    );
    assert_eq!(
        operation["responses"]["201"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/Role"
    );
    let headers: Vec<&str> = operation["responses"]["201"]["headers"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(headers, ["etag", "location"]);
    let parameters = operation["parameters"].as_array().unwrap();
    assert_eq!(parameters.len(), 2);
    assert_eq!(parameters[0]["name"], "Idempotency-Key");
    assert_eq!(parameters[0]["in"], "header");
    assert_eq!(parameters[1]["name"], "Prefer");
    assert_eq!(parameters[1]["in"], "header");
    assert_eq!(parameters[1]["required"], false);
    let schemas = &json["components"]["schemas"];
    assert_eq!(schemas["CreateRoleRequest"]["additionalProperties"], false);
    assert_eq!(schemas["CreateRoleRequest"]["required"], json!(["name"]));
    assert_eq!(
        schemas["CreateRoleRequest"]["properties"]["name"]["maxLength"],
        100
    );
    assert_eq!(
        schemas["CreateRoleRequest"]["properties"]["description"]["maxLength"],
        1000
    );
    assert!(
        schemas["RolePage"]["properties"]
            .get("nextCursor")
            .is_some()
    );
}

#[test]
fn the_role_update_documents_its_request_headers_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/roles/{id}"]["patch"];

    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/UpdateRoleRequest"
    );
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/Role"
    );
    let headers: Vec<&str> = operation["responses"]["200"]["headers"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(headers, ["etag"]);
    let parameters: Vec<(&str, &str, bool)> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| {
            (
                parameter["name"].as_str().unwrap(),
                parameter["in"].as_str().unwrap(),
                parameter["required"].as_bool().unwrap_or(false),
            )
        })
        .collect();
    assert_eq!(
        parameters,
        [
            ("id", "path", true),
            ("If-Match", "header", true),
            ("Idempotency-Key", "header", false),
            ("Prefer", "header", false)
        ]
    );
    let schema = &json["components"]["schemas"]["UpdateRoleRequest"];
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema.get("required").is_none());
    assert_eq!(schema["properties"]["name"]["maxLength"], 100);
    assert_eq!(schema["properties"]["description"]["maxLength"], 1000);
}

#[test]
fn the_role_list_documents_its_query_parameters() {
    let json = json_document();
    let operation = &json["paths"]["/api/roles"]["get"];

    let mut names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["after", "kind", "limit", "namePrefix"]);
    assert_eq!(
        json["paths"]["/api/roles/{id}"]["get"]["parameters"][0]["in"],
        "path"
    );
}

#[test]
fn documents_the_assignment_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/user-roles",
            "post",
            "api_user_roles_post",
            [
                "201", "202", "400", "401", "409", "413", "415", "422", "default",
            ]
            .as_slice(),
        ),
        (
            "/api/user-roles",
            "get",
            "api_user_roles_get",
            ["200", "400", "401", "422", "default"].as_slice(),
        ),
        (
            "/api/user-roles/{id}",
            "get",
            "api_user_roles_id_get",
            ["200", "400", "401", "404", "422", "default"].as_slice(),
        ),
        (
            "/api/user-roles/{id}",
            "patch",
            "api_user_roles_id_patch",
            [
                "200", "202", "400", "401", "404", "412", "413", "415", "422", "428", "default",
            ]
            .as_slice(),
        ),
        (
            "/api/user-roles/{id}",
            "delete",
            "api_user_roles_id_delete",
            [
                "202", "204", "400", "401", "404", "412", "422", "428", "default",
            ]
            .as_slice(),
        ),
    ];

    for (path, method, operation_id, statuses) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        for status in statuses.iter().filter(|status| !status.starts_with('2')) {
            assert_eq!(
                operation["responses"][status]["content"]["application/problem+json"]["schema"]["$ref"],
                "#/components/schemas/Problem",
                "{operation_id} {status}"
            );
        }
        assert!(
            operation["responses"]["204"].get("content").is_none(),
            "{operation_id}"
        );
    }
}

#[test]
fn the_assignment_creation_documents_its_request_headers_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/user-roles"]["post"];

    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/AssignUserRoleRequest"
    );
    assert_eq!(
        operation["responses"]["201"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/UserRole"
    );
    let headers: Vec<&str> = operation["responses"]["201"]["headers"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        headers,
        [
            "etag",
            "iam-policy-offset",
            "iam-policy-version",
            "iam-propagation",
            "iam-propagation-pods-acknowledged",
            "iam-propagation-pods-timed-out",
            "location"
        ]
    );
    let parameters = operation["parameters"].as_array().unwrap();
    assert_eq!(parameters.len(), 2);
    assert_eq!(parameters[0]["name"], "Idempotency-Key");
    assert_eq!(parameters[0]["in"], "header");
    assert_eq!(parameters[1]["name"], "Prefer");
    assert_eq!(parameters[1]["in"], "header");
    let schemas = &json["components"]["schemas"];
    assert_eq!(
        schemas["AssignUserRoleRequest"]["additionalProperties"],
        false
    );
    assert_eq!(
        schemas["AssignUserRoleRequest"]["required"],
        json!(["subject", "roleId", "scope"])
    );
    assert_eq!(
        schemas["AssignmentSubject"]["required"],
        json!(["kind", "id"])
    );
    assert!(
        schemas["UserRolePage"]["properties"]
            .get("nextCursor")
            .is_some()
    );
}

#[test]
fn the_assignment_update_and_revocation_document_their_versioning_headers_and_schemas() {
    let json = json_document();
    let patch = &json["paths"]["/api/user-roles/{id}"]["patch"];
    let delete = &json["paths"]["/api/user-roles/{id}"]["delete"];

    assert_eq!(
        patch["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/UpdateUserRoleRequest"
    );
    assert_eq!(
        patch["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/UserRole"
    );
    assert!(delete.get("requestBody").is_none());
    for operation in [patch, delete] {
        let mut names: Vec<&str> = operation["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|parameter| parameter["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["Idempotency-Key", "If-Match", "Prefer", "id"]);
    }
    let schema = &json["components"]["schemas"]["UpdateUserRoleRequest"];
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["expiresAt"]));
}

#[test]
fn the_assignment_list_documents_its_query_parameters() {
    let json = json_document();
    let operation = &json["paths"]["/api/user-roles"]["get"];

    let mut names: Vec<&str> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "after",
            "includeExpired",
            "limit",
            "projectId",
            "roleId",
            "subjectId",
            "subjectKind"
        ]
    );
    assert_eq!(
        json["paths"]["/api/user-roles/{id}"]["get"]["parameters"][0]["in"],
        "path"
    );
}

#[test]
fn the_bearer_scheme_is_an_http_bearer_jwt_scheme() {
    let json = json_document();

    assert_eq!(BEARER_AUTH, "bearerAuth");
    let scheme = &json["components"]["securitySchemes"]["bearerAuth"];
    assert_eq!(scheme["type"], "http");
    assert_eq!(scheme["scheme"], "bearer");
    assert_eq!(scheme["bearerFormat"], "JWT");
}

#[test]
fn the_token_resolution_schemas_never_echo_the_credential() {
    let json = json_document();
    let schemas = &json["components"]["schemas"];

    assert_eq!(
        schemas["TokenResolutionRequest"]["properties"]["credential"]["maxLength"],
        8192
    );
    assert_eq!(
        schemas["TokenResolutionRequest"]["additionalProperties"],
        false
    );
    assert!(
        schemas["TokenResolution"]["properties"]
            .get("credential")
            .is_none()
    );
    assert_eq!(schemas["TokenResolution"]["required"], json!(["resolved"]));
}

#[test]
fn carries_the_server_the_tags_and_only_the_bearer_scheme() {
    let json = json_document();

    assert_eq!(
        json["servers"],
        json!([{ "url": "/", "description": "Current host" }])
    );
    let mut tags = json["tags"].as_array().unwrap().clone();
    tags.sort_by_key(|tag| tag["name"].as_str().map(str::to_owned));
    assert_eq!(
        tags,
        [
            json!({ "name": "ExampleApiResource", "description": "Template example resource endpoints." }),
            json!({ "name": "HealthCheck", "description": "Runtime health-check endpoints." }),
            json!({ "name": "iam", "description": "IAM endpoints: authentication and authorization of API callers." }),
        ]
    );
    let schemes: Vec<&str> = json["components"]["securitySchemes"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(schemes, ["bearerAuth"]);
    assert!(json.get("security").is_none());
}

#[test]
fn defines_exactly_the_documented_schemas() {
    let json = json_document();
    let schemas = json["components"]["schemas"].as_object().unwrap();

    let names: Vec<&str> = schemas.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "AccessDecision",
            "AccessDecisionPage",
            "AccessScopes",
            "AccessSubject",
            "AccessValidation",
            "AccessValidationBatch",
            "AccessValidationGraphQlTarget",
            "AccessValidationRestTarget",
            "AllProjects",
            "ApplyRouteConfigurationRequest",
            "AssignUserRoleRequest",
            "AssignmentScope",
            "AssignmentSubject",
            "BulkOperation",
            "BulkOperationPage",
            "BulkOperationPropagation",
            "CompositionFailure",
            "CoordinateFlags",
            "CreateExampleApiResourceRequest",
            "CreateGraphQlPermissionsRequest",
            "CreateRatePolicyRequest",
            "CreateRestPermissionsRequest",
            "CreateRoleRequest",
            "CreateRouteRequest",
            "CreateUpstreamRequest",
            "DeletedRatePolicy",
            "DeletedRole",
            "DependencyFailure",
            "EffectivePermission",
            "ExampleApiResource",
            "FlagDowngrade",
            "GlobalTokenCutoff",
            "GrantingRole",
            "GraphQlPermission",
            "GraphQlPermissionPage",
            "GraphQlPermissionsActivation",
            "GraphQlSpec",
            "GraphQlSpecDiff",
            "GraphQlSpecPage",
            "GraphQlSpecSummary",
            "KeyRename",
            "LoadGraphQlSpecRequest",
            "LoadOpenApiSpecRequest",
            "OpenApiSpec",
            "OpenApiSpecDiff",
            "OpenApiSpecPage",
            "OpenApiSpecSummary",
            "OperationFlagDowngrade",
            "OperationFlags",
            "OperationWildcardGain",
            "PodPolicyStatus",
            "PolicyStatus",
            "PolicyVersionPropagation",
            "Problem",
            "RatePolicy",
            "RatePolicyPage",
            "RegisterSubgraphRequest",
            "RegisterTrustedDocumentRequest",
            "RemovedGrant",
            "RemovedOperationGrant",
            "RemovedSubgraph",
            "RemovedTrustedDocument",
            "RestPermission",
            "RestPermissionPage",
            "RestPermissionsActivation",
            "ResyncPolicyRequest",
            "RetireSpecRequest",
            "RevocationResult",
            "RevokeSessionsRequest",
            "Role",
            "RolePage",
            "RolePermission",
            "RolePermissions",
            "Route",
            "RouteConfiguration",
            "RouteConfigurationChange",
            "RouteConfigurationDiff",
            "RouteCorsPolicy",
            "RouteDeclaration",
            "RouteEnforcement",
            "RouteFederation",
            "RouteMethod",
            "RoutePage",
            "RouteRetryPolicy",
            "RouteTraffic",
            "SecurityAuditChainVerification",
            "SecurityAuditEvent",
            "SecurityAuditEventPage",
            "SessionRevocation",
            "SessionRevocationPage",
            "SetGlobalTokenCutoffRequest",
            "SetRolePermissionsRequest",
            "SpecRetirement",
            "Subgraph",
            "SubgraphPage",
            "TokenResolution",
            "TokenResolutionRequest",
            "TrustedDocument",
            "TrustedDocumentPage",
            "UpdateRatePolicyRequest",
            "UpdateRoleRequest",
            "UpdateRouteRequest",
            "UpdateUpstreamRequest",
            "UpdateUserRoleRequest",
            "Upstream",
            "UpstreamPage",
            "UpstreamProtocol",
            "UserRole",
            "UserRolePage",
            "UserRolePermissions",
            "UserTokenCutoff",
            "ValidateAccessBatchRequest",
            "ValidateAccessRequest",
            "Violation",
            "WildcardGain",
        ]
    );
    assert_eq!(
        schemas["CreateExampleApiResourceRequest"]["additionalProperties"],
        false
    );
    assert_eq!(
        schemas["ExampleApiResource"]["properties"]["id"]["format"],
        "uuid"
    );
}

#[test]
fn the_create_response_documents_the_location_header() {
    let json = json_document();

    let created = &json["paths"]["/api/example_api_resources"]["post"]["responses"]["201"];
    assert!(created["headers"]["location"].is_object());
}

#[test]
fn the_yaml_is_the_document_in_yaml() {
    let text = yaml().unwrap();

    assert!(text.starts_with("openapi: 3.1.0\n"));
    assert!(text.contains("operationId: api_health_get\n"));
    assert!(text.ends_with('\n'));
}

#[test]
fn twenty_generations_are_byte_identical() {
    let first = yaml().unwrap();

    for _ in 0..20 {
        assert_eq!(yaml().unwrap(), first);
    }
}

#[test]
fn an_export_error_names_the_document_and_keeps_its_cause() {
    let cause = std::io::Error::other("disk on fire");

    let error = ExportError::new(cause);

    assert_eq!(
        error.to_string(),
        "the OpenAPI document could not be serialised"
    );
    let source = std::error::Error::source(&error).unwrap();
    assert_eq!(source.to_string(), "disk on fire");
}

#[test]
fn the_iam_document_holds_the_iam_operations_alone() {
    let value: Value = serde_json::from_str(&iam_document().unwrap()).unwrap();
    let paths = value["paths"].as_object().unwrap();

    assert_eq!(paths["/api/roles"]["post"]["tags"], json!(["iam"]));
    assert!(!paths.contains_key("/api/health"));
    assert!(!paths.contains_key("/api/example_api_resources"));
    for item in paths.values() {
        for (name, operation) in item.as_object().unwrap() {
            if OPERATION_MEMBERS.contains(&name.as_str()) {
                assert_eq!(operation["tags"], json!(["iam"]), "{name}");
            }
        }
    }
}

#[test]
fn the_iam_document_is_an_openapi_document_that_iam_parses() {
    let text = iam_document().unwrap();

    let operations = iam_application::http::JsonOpenApiDocumentParser
        .parse(&text)
        .unwrap();

    assert!(!operations.is_empty());
}

#[test]
fn the_iam_document_is_byte_identical_across_generations() {
    let first = iam_document().unwrap();

    for _ in 0..20 {
        assert_eq!(iam_document().unwrap(), first);
    }
}

#[test]
fn a_path_item_keeps_the_operations_of_the_tag_and_loses_the_others() {
    let mut item = json!({
        "get": {"tags": ["iam"]},
        "post": {"tags": ["other"]},
        "parameters": []
    });

    assert!(retain_tagged(&mut item, "iam"));

    assert_eq!(item, json!({"get": {"tags": ["iam"]}, "parameters": []}));
}

#[rstest]
#[case::only_other_tags(json!({"get": {"tags": ["other"]}}))]
#[case::no_tags(json!({"get": {}}))]
#[case::tags_of_another_type(json!({"get": {"tags": "iam"}}))]
#[case::not_an_object(json!("text"))]
fn a_path_item_without_an_operation_of_the_tag_is_dropped(#[case] mut item: Value) {
    assert!(!retain_tagged(&mut item, "iam"));
}

#[test]
fn a_document_without_paths_is_returned_unchanged_in_content() {
    let document = utoipa::openapi::OpenApiBuilder::new().build();

    let text = tagged_json(&document, "iam").unwrap();

    let value: Value = serde_json::from_str(&text).unwrap();
    assert!(value["paths"].as_object().unwrap().is_empty());
}

#[rstest]
#[case::no_paths(json!({"openapi": "3.1.0"}))]
#[case::paths_that_are_not_an_object(json!({"openapi": "3.1.0", "paths": []}))]
fn a_json_document_without_a_paths_object_is_left_as_it_is(#[case] mut document: Value) {
    let before = document.clone();

    retain_tagged_paths(&mut document, "iam");

    assert_eq!(document, before);
}

#[test]
fn the_paths_without_an_operation_of_the_tag_are_removed_from_a_json_document() {
    let mut document = json!({"paths": {
        "/kept": {"get": {"tags": ["iam"]}},
        "/dropped": {"get": {"tags": ["other"]}}
    }});

    retain_tagged_paths(&mut document, "iam");

    assert_eq!(
        document,
        json!({"paths": {"/kept": {"get": {"tags": ["iam"]}}}})
    );
}

#[test]
fn the_effective_permissions_document_their_parameters_responses_and_schemas() {
    let json = json_document();
    let operation = &json["paths"]["/api/users/{userId}/role-permissions"]["get"];

    assert_eq!(
        operation["operationId"],
        "api_users_user_id_role_permissions_get"
    );
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/UserRolePermissions"
    );
    let mut statuses: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        ["200", "400", "401", "403", "413", "415", "422", "default"]
    );
    let mut parameters: Vec<(&str, &str)> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| Some((parameter["name"].as_str()?, parameter["in"].as_str()?)))
        .collect();
    parameters.sort_unstable();
    assert_eq!(
        parameters,
        [
            ("projectId", "query"),
            ("service", "query"),
            ("userId", "path")
        ]
    );
    let schemas = &json["components"]["schemas"];
    assert_eq!(
        schemas["UserRolePermissions"]["required"],
        json!(["userId", "policyVersion", "permissions"])
    );
}

#[test]
fn the_role_permissions_document_their_responses_headers_and_schemas() {
    let json = json_document();
    let path = &json["paths"]["/api/roles/{id}/permissions"];

    let read = &path["get"];
    assert_eq!(read["operationId"], "api_roles_id_permissions_get");
    assert_eq!(read["tags"], json!(["iam"]));
    assert_eq!(read["security"], json!([{ "bearerAuth": [] }]));
    assert_eq!(
        read["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/RolePermissions"
    );
    assert!(read["responses"]["200"]["headers"]["etag"].is_object());
    assert!(read["responses"]["404"].is_object());

    let replace = &path["put"];
    assert_eq!(replace["operationId"], "api_roles_id_permissions_put");
    assert_eq!(replace["tags"], json!(["iam"]));
    assert_eq!(replace["security"], json!([{ "bearerAuth": [] }]));
    let mut statuses: Vec<&str> = replace["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        [
            "200", "202", "400", "401", "403", "404", "409", "412", "413", "415", "422", "428",
            "default"
        ]
    );
    let headers = &replace["responses"]["200"]["headers"];
    assert!(headers["etag"].is_object());
    assert!(headers["iam-policy-version"].is_object());
    assert!(headers["iam-policy-offset"].is_object());
    let pending = &replace["responses"]["202"]["headers"];
    assert!(pending["iam-policy-version"].is_object());
    assert!(pending["iam-propagation-status"].is_object());
    let mut names: Vec<&str> = replace["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter["name"].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Idempotency-Key", "If-Match", "Prefer", "id"]);
    let request = &json["components"]["schemas"]["SetRolePermissionsRequest"];
    assert_eq!(request["properties"]["keys"]["maxItems"], 5000);
    let grant = &json["components"]["schemas"]["RolePermission"];
    for field in ["key", "kind", "service", "active", "wildcard"] {
        assert!(grant["properties"][field].is_object(), "{field}");
    }
}

#[test]
fn documents_the_batch_access_validation_operation() {
    let json = json_document();
    let operation = &json["paths"]["/api/access-validations/batch"]["post"];

    assert_eq!(
        operation["operationId"],
        "api_access_validations_batch_post"
    );
    assert_eq!(operation["tags"], json!(["iam"]));
    assert_eq!(operation["security"], json!([{ "bearerAuth": [] }]));
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/ValidateAccessBatchRequest"
    );
    assert_eq!(
        operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/AccessValidationBatch"
    );
    let mut documented: Vec<&str> = operation["responses"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    documented.sort_unstable();
    assert_eq!(
        documented,
        ["200", "400", "401", "403", "413", "415", "422", "default"]
    );
    let checks =
        &json["components"]["schemas"]["ValidateAccessBatchRequest"]["properties"]["checks"];
    assert_eq!(checks["minItems"], 1);
    assert_eq!(checks["maxItems"], 100);
}

#[test]
fn documents_the_upstream_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/upstreams",
            "post",
            "api_upstreams_post",
            [
                "201", "202", "400", "401", "403", "409", "413", "415", "422", "default",
            ]
            .as_slice(),
        ),
        (
            "/api/upstreams",
            "get",
            "api_upstreams_get",
            ["200", "400", "401", "403", "422", "default"].as_slice(),
        ),
        (
            "/api/upstreams/{id}",
            "get",
            "api_upstreams_id_get",
            ["200", "400", "401", "403", "404", "422", "default"].as_slice(),
        ),
        (
            "/api/upstreams/{id}",
            "patch",
            "api_upstreams_id_patch",
            [
                "200", "202", "400", "401", "403", "404", "409", "412", "413", "415", "422", "428",
                "default",
            ]
            .as_slice(),
        ),
        (
            "/api/upstreams/{id}",
            "delete",
            "api_upstreams_id_delete",
            [
                "202", "204", "400", "401", "403", "404", "409", "412", "422", "428", "default",
            ]
            .as_slice(),
        ),
    ];

    for (path, method, operation_id, statuses) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        for status in statuses.iter().filter(|status| !status.starts_with('2')) {
            assert_eq!(
                operation["responses"][status]["content"]["application/problem+json"]["schema"]["$ref"],
                "#/components/schemas/Problem",
                "{operation_id} {status}"
            );
        }
    }
}

#[test]
fn the_upstream_schemas_name_the_members_of_fr_56() {
    let json = json_document();
    let schemas = &json["components"]["schemas"];

    assert_eq!(
        schemas["CreateUpstreamRequest"]["required"],
        json!([
            "name",
            "namespace",
            "service",
            "catalogService",
            "port",
            "protocol"
        ])
    );
    let response = &schemas["Upstream"]["properties"];
    for member in [
        "id",
        "name",
        "namespace",
        "service",
        "catalogService",
        "forwardCredentials",
        "port",
        "protocol",
        "connectTimeoutMs",
        "responseTimeoutMs",
        "concurrencyLimit",
        "retryBudgetPercent",
        "outlierConsecutiveErrors",
        "system",
        "version",
        "createdAt",
        "updatedAt",
    ] {
        assert!(response[member].is_object(), "{member}");
    }
    assert_eq!(
        json["paths"]["/api/upstreams/{id}"]["get"]["responses"]["200"]["content"]["application/json"]
            ["schema"]["$ref"],
        "#/components/schemas/Upstream"
    );
}

#[test]
fn documents_the_security_audit_reads_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/security-audit-events",
            "api_security_audit_events_get",
            "SecurityAuditEventPage",
            ["200", "400", "401", "403", "422", "default"].as_slice(),
        ),
        (
            "/api/security-audit-events/{id}",
            "api_security_audit_events_id_get",
            "SecurityAuditEvent",
            ["200", "400", "401", "403", "404", "422", "default"].as_slice(),
        ),
    ];

    for (path, operation_id, schema, statuses) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            format!("#/components/schemas/{schema}"),
            "{operation_id}"
        );
    }
}

#[test]
fn documents_the_revocation_reads_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/session-revocations",
            "api_session_revocations_get",
            "SessionRevocationPage",
            ["200", "400", "401", "403", "422", "default"].as_slice(),
        ),
        (
            "/api/session-revocations/{id}",
            "api_session_revocations_id_get",
            "SessionRevocation",
            ["200", "400", "401", "403", "404", "422", "default"].as_slice(),
        ),
        (
            "/api/users/{userId}/token-cutoff",
            "api_users_user_id_token_cutoff_get",
            "UserTokenCutoff",
            ["200", "400", "401", "403", "404", "422", "default"].as_slice(),
        ),
        (
            "/api/global-token-cutoffs/current",
            "api_global_token_cutoffs_current_get",
            "GlobalTokenCutoff",
            ["200", "401", "403", "404", "default"].as_slice(),
        ),
    ];

    for (path, operation_id, schema, statuses) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            format!("#/components/schemas/{schema}"),
            "{operation_id}"
        );
    }
}

#[test]
fn the_revocation_schemas_name_the_source_and_the_actor_of_fr_81() {
    let json = json_document();
    let schemas = &json["components"]["schemas"];

    for (schema, members) in [
        (
            "SessionRevocation",
            ["id", "sessionId", "userId", "source", "actor", "revokedAt"].as_slice(),
        ),
        (
            "UserTokenCutoff",
            ["userId", "tokensValidAfter", "source", "actor", "updatedAt"].as_slice(),
        ),
        (
            "GlobalTokenCutoff",
            ["tokensValidAfter", "source", "actor", "setAt"].as_slice(),
        ),
    ] {
        for member in members {
            assert!(
                schemas[schema]["properties"][member].is_object(),
                "{schema}.{member}"
            );
        }
    }
    let parameters: Vec<&str> = json["paths"]["/api/session-revocations"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        parameters,
        ["limit", "after", "userId", "source", "from", "until"]
    );
}

#[test]
fn the_security_audit_schemas_name_the_members_of_fr_52() {
    let json = json_document();
    let record = &json["components"]["schemas"]["SecurityAuditEvent"]["properties"];

    for member in [
        "id",
        "seq",
        "occurredAt",
        "actor",
        "callerService",
        "action",
        "targetType",
        "targetId",
        "scope",
        "before",
        "after",
        "outcome",
        "reason",
        "policyVersion",
        "requestId",
        "prevHash",
        "hash",
    ] {
        assert!(record[member].is_object(), "{member}");
    }
    let parameters: Vec<&str> = json["paths"]["/api/security-audit-events"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        parameters,
        [
            "limit",
            "after",
            "from",
            "until",
            "actor",
            "action",
            "targetType",
            "targetId",
            "outcome"
        ]
    );
}

#[test]
fn documents_the_access_decision_reads_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        (
            "/api/access-decisions",
            "api_access_decisions_get",
            "AccessDecisionPage",
            ["200", "400", "401", "403", "422", "503", "504", "default"].as_slice(),
        ),
        (
            "/api/access-decisions/{id}",
            "api_access_decisions_id_get",
            "AccessDecision",
            [
                "200", "400", "401", "403", "404", "422", "503", "504", "default",
            ]
            .as_slice(),
        ),
    ];

    for (path, operation_id, schema, statuses) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            format!("#/components/schemas/{schema}"),
            "{operation_id}"
        );
    }
}

#[test]
fn the_access_decision_schemas_and_parameters_name_the_members_of_fr_51() {
    let json = json_document();
    let record = &json["components"]["schemas"]["AccessDecision"]["properties"];

    for member in [
        "id",
        "occurredAt",
        "method",
        "host",
        "routeId",
        "routeTemplate",
        "status",
        "upstream",
        "latencyUs",
        "bytesIn",
        "bytesOut",
        "requestId",
        "subjectId",
        "subjectKind",
        "decision",
        "reason",
        "permissionKey",
        "denied",
        "projectId",
        "policyVersion",
    ] {
        assert!(record[member].is_object(), "{member}");
    }
    assert!(record["credentialDigestPrefix"].is_null());
    let parameters: Vec<&str> = json["paths"]["/api/access-decisions"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| parameter["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        parameters,
        [
            "limit",
            "after",
            "from",
            "until",
            "subjectId",
            "subjectKind",
            "decision",
            "reason",
            "upstream",
            "routeId",
            "status"
        ]
    );
}

#[test]
fn documents_the_route_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        ("/api/routes", "post", "api_routes_post"),
        ("/api/routes", "get", "api_routes_get"),
        ("/api/routes/{id}", "get", "api_routes_id_get"),
        ("/api/routes/{id}", "patch", "api_routes_id_patch"),
        ("/api/routes/{id}", "delete", "api_routes_id_delete"),
    ];

    for (path, method, operation_id) in cases {
        let operation = &json["paths"][path][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["401"]["content"]["application/problem+json"]["schema"]["$ref"],
            "#/components/schemas/Problem",
            "{operation_id}"
        );
    }
}

#[test]
fn the_route_schemas_name_the_members_of_fr_57() {
    let json = json_document();
    let schemas = &json["components"]["schemas"];

    assert_eq!(
        schemas["CreateRouteRequest"]["required"],
        json!(["host", "methods", "pathPattern", "service", "upstreamId"])
    );
    let parts = schemas["Route"]["allOf"].as_array().unwrap();
    assert!(
        parts
            .iter()
            .any(|part| part["$ref"] == "#/components/schemas/RouteTraffic")
    );
    let response = parts
        .iter()
        .map(|part| &part["properties"])
        .find(|properties| properties.is_object())
        .unwrap();
    for member in [
        "id",
        "host",
        "methods",
        "pathPattern",
        "service",
        "upstreamId",
        "anonymous",
        "enforcement",
        "bodyLimitBytes",
        "requestTimeoutMs",
        "idleTimeoutMs",
        "retryPolicy",
        "ratePolicyIds",
        "cors",
        "system",
        "version",
        "createdAt",
        "updatedAt",
    ] {
        assert!(response[member].is_object(), "{member}");
    }
    let traffic = &schemas["RouteTraffic"]["properties"];
    for member in ["graphql", "streaming"] {
        assert!(traffic[member].is_object(), "{member}");
    }
    assert!(
        parts
            .iter()
            .any(|part| part["$ref"] == "#/components/schemas/RouteFederation")
    );
    assert_eq!(
        schemas["RouteFederation"]["properties"]["federated"]["type"],
        json!("boolean")
    );
    assert_eq!(
        schemas["RouteFederation"]["properties"]["trustedDocumentsOnly"]["type"],
        json!("boolean")
    );
    assert_eq!(
        schemas["RouteFederation"]["required"],
        json!(["federated", "trustedDocumentsOnly"])
    );
    assert_eq!(
        json["paths"]["/api/routes/{id}"]["get"]["responses"]["200"]["content"]["application/json"]
            ["schema"]["$ref"],
        "#/components/schemas/Route"
    );
}

#[test]
fn documents_the_route_configuration_operations_with_the_bearer_requirement_and_the_iam_tag() {
    let json = json_document();
    let cases = [
        ("get", "api_route_configurations_host_get"),
        ("put", "api_route_configurations_host_put"),
    ];

    for (method, operation_id) in cases {
        let operation = &json["paths"]["/api/route-configurations/{host}"][method];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["401"]["content"]["application/problem+json"]["schema"]["$ref"],
            "#/components/schemas/Problem",
            "{operation_id}"
        );
    }
}

#[test]
fn the_route_configuration_replacement_documents_its_preconditions_and_statuses() {
    let json = json_document();
    let operation = &json["paths"]["/api/route-configurations/{host}"]["put"];

    let parameters: Vec<(&str, &str)> = operation["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|parameter| {
            (
                parameter["name"].as_str().unwrap(),
                parameter["in"].as_str().unwrap(),
            )
        })
        .collect();
    for expected in [
        ("host", "path"),
        ("If-Match", "header"),
        ("Prefer", "header"),
        ("dryRun", "query"),
    ] {
        assert!(parameters.contains(&expected), "{expected:?}");
    }
    for status in ["200", "202", "403", "409", "412", "422", "428"] {
        assert!(operation["responses"][status].is_object(), "{status}");
    }
    assert_eq!(
        operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/ApplyRouteConfigurationRequest"
    );
    let schemas = &json["components"]["schemas"];
    assert_eq!(
        schemas["ApplyRouteConfigurationRequest"]["required"],
        json!(["routes"])
    );
    assert_eq!(
        schemas["RouteDeclaration"]["required"],
        json!(["methods", "pathPattern", "service", "upstreamId"])
    );
    for member in [
        "added",
        "changed",
        "removed",
        "dryRun",
        "version",
        "revocation",
    ] {
        assert!(
            schemas["RouteConfigurationDiff"]["properties"][member].is_object(),
            "{member}"
        );
    }
}

#[test]
fn documents_the_policy_status_and_the_propagation_wait_with_the_bearer_requirement() {
    let json = json_document();
    let cases = [
        (
            "/api/policy-status",
            "api_policy_status_get",
            "PolicyStatus",
            ["200", "401", "403", "503", "default"].as_slice(),
        ),
        (
            "/api/policy-versions/{version}/propagation",
            "api_policy_versions_version_propagation_get",
            "PolicyVersionPropagation",
            ["200", "400", "401", "403", "422", "503", "default"].as_slice(),
        ),
    ];

    for (path, operation_id, schema, statuses) in cases {
        let operation = &json["paths"][path]["get"];
        assert_eq!(operation["operationId"], operation_id);
        assert_eq!(operation["tags"], json!(["iam"]), "{operation_id}");
        assert_eq!(
            operation["security"],
            json!([{ "bearerAuth": [] }]),
            "{operation_id}"
        );
        let mut documented: Vec<&str> = operation["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        assert_eq!(
            documented,
            with_problem_statuses(statuses),
            "{operation_id}"
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
            format!("#/components/schemas/{schema}"),
            "{operation_id}"
        );
    }
}

#[test]
fn the_policy_status_schemas_name_the_members_of_fr_82_and_fr_83() {
    let json = json_document();
    let schemas = &json["components"]["schemas"];

    for (schema, members) in [
        (
            "PolicyStatus",
            [
                "committedVersion",
                "publishedVersion",
                "publishedOffset",
                "logEpoch",
                "outboxAgeMs",
                "userEventsConsumerLagMs",
                "pods",
            ]
            .as_slice(),
        ),
        (
            "PodPolicyStatus",
            ["name", "appliedVersion", "proofAgeMs"].as_slice(),
        ),
        (
            "PolicyVersionPropagation",
            [
                "policyVersion",
                "status",
                "podsAcknowledged",
                "podsTimedOut",
            ]
            .as_slice(),
        ),
    ] {
        for member in members {
            assert!(
                schemas[schema]["properties"][member].is_object(),
                "{schema}.{member}"
            );
        }
    }
    let parameters =
        &json["paths"]["/api/policy-versions/{version}/propagation"]["get"]["parameters"];
    assert_eq!(parameters[0]["name"], "version");
    assert_eq!(parameters[0]["in"], "path");
}

#[test]
fn every_iam_operation_documents_the_problem_responses() {
    let json = json_document();
    let mut checked = 0_usize;
    for (path, item) in json["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            if operation["tags"] != json!(["iam"]) {
                continue;
            }
            checked += 1;
            for status in ["400", "401", "403", "413", "415", "422", "default"] {
                assert_eq!(
                    operation["responses"][status]["content"]["application/problem+json"]["schema"]
                        ["$ref"],
                    "#/components/schemas/Problem",
                    "{method} {path} {status}"
                );
            }
            assert_eq!(
                operation["responses"]["401"]["headers"]["www-authenticate"]["description"],
                "The `Bearer` challenge.",
                "{method} {path}"
            );
        }
    }
    assert_eq!(checked, 71);
}

#[test]
fn the_template_operations_keep_the_responses_they_document() {
    let json = json_document();
    let statuses = |path: &str, method: &str| {
        let mut documented: Vec<&str> = json["paths"][path][method]["responses"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        documented.sort_unstable();
        documented
    };

    assert_eq!(statuses("/api/health", "get"), ["204", "500", "default"]);
    assert_eq!(
        statuses("/api/example_api_resources/{id}", "get"),
        ["200", "400", "404", "default"]
    );
}

#[test]
fn the_problem_responses_keep_what_an_operation_documents_itself() {
    let json = json_document();
    let validate = &json["paths"]["/api/access-validations"]["post"]["responses"];

    assert_eq!(
        validate["403"]["description"],
        "The caller may not validate access."
    );
    let completed = &json["paths"]["/api/roles"]["get"]["responses"]["403"];
    assert_eq!(
        completed["description"],
        "The caller's token does not carry the catalogue key of the operation."
    );
}

#[test]
fn a_response_that_cannot_be_built_is_never_added() {
    let mut responses = Responses::new();
    add_problem_responses(&mut responses);

    assert_eq!(responses.responses.len(), PROBLEM_RESPONSES.len());
    assert!(problem_response("Invalid input.", false).is_some());
}

/// The fields of the object type `name` in the SDL, from the lines that hold two spaces of
/// indentation and a field name.
fn fields_of(sdl: &str, name: &str) -> Vec<String> {
    let header = format!("type {name} {{");
    let mut fields = Vec::new();
    let mut inside = false;
    for line in sdl.lines() {
        if line == header {
            inside = true;
        } else if inside && line == "}" {
            break;
        } else if inside && line.starts_with("  ") && !line.starts_with("   ") {
            let field: String = line
                .trim_start()
                .chars()
                .take_while(|character| character.is_alphanumeric() || *character == '_')
                .collect();
            if !field.is_empty() {
                fields.push(field);
            }
        }
    }
    fields
}

/// One row of the API Surface Summary: the capability, its REST operations and its GraphQL
/// operations as `Type.field`.
type CapabilityRow = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const CAPABILITIES: [CapabilityRow; 54] = [
    (
        "Validate access",
        &["post /api/access-validations"],
        &["Query.validateAccess"],
    ),
    (
        "Validate access, batch",
        &["post /api/access-validations/batch"],
        &["Query.validateAccessBatch"],
    ),
    (
        "Resolve token",
        &["post /api/token-resolutions"],
        &["Query.resolveToken"],
    ),
    (
        "Create role",
        &["post /api/roles"],
        &["Mutation.createRole"],
    ),
    (
        "Get role, list roles",
        &["get /api/roles/{id}", "get /api/roles"],
        &["Query.role", "Query.roles"],
    ),
    (
        "Update role",
        &["patch /api/roles/{id}"],
        &["Mutation.updateRole"],
    ),
    (
        "Delete role",
        &["delete /api/roles/{id}"],
        &["Mutation.deleteRole"],
    ),
    (
        "Get, set role grants",
        &[
            "get /api/roles/{id}/permissions",
            "put /api/roles/{id}/permissions",
        ],
        &["Role.permissions", "Mutation.setRolePermissions"],
    ),
    (
        "Assign role",
        &["post /api/user-roles"],
        &["Mutation.assignUserRole"],
    ),
    (
        "Get, list assignments",
        &["get /api/user-roles/{id}", "get /api/user-roles"],
        &["Query.userRole", "Query.userRoles"],
    ),
    (
        "Update assignment",
        &["patch /api/user-roles/{id}"],
        &["Mutation.updateUserRole"],
    ),
    (
        "Revoke assignment",
        &["delete /api/user-roles/{id}"],
        &["Mutation.revokeUserRole"],
    ),
    (
        "Load GraphQL spec",
        &["post /api/graphql-specs"],
        &["Mutation.loadGraphqlSpec"],
    ),
    (
        "Get GraphQL specs and diff",
        &[
            "get /api/graphql-specs",
            "get /api/graphql-specs/{id}",
            "get /api/graphql-specs/{id}/diff",
        ],
        &[
            "Query.graphqlSpecs",
            "Query.graphqlSpec",
            "GraphqlSpec.diff",
        ],
    ),
    (
        "Create GraphQL permissions",
        &["post /api/graphql-specs/{id}/permissions"],
        &["Mutation.createGraphqlPermissions"],
    ),
    (
        "Get GraphQL permissions",
        &[
            "get /api/graphql-permissions",
            "get /api/graphql-permissions/{id}",
        ],
        &["Query.graphqlPermissions", "Query.graphqlPermission"],
    ),
    (
        "Load OpenAPI spec",
        &["post /api/openapi-specs"],
        &["Mutation.loadOpenapiSpec"],
    ),
    (
        "Get OpenAPI specs and diff",
        &[
            "get /api/openapi-specs",
            "get /api/openapi-specs/{id}",
            "get /api/openapi-specs/{id}/diff",
        ],
        &[
            "Query.openapiSpecs",
            "Query.openapiSpec",
            "OpenApiSpec.diff",
        ],
    ),
    (
        "Create REST permissions",
        &["post /api/openapi-specs/{id}/permissions"],
        &["Mutation.createRestPermissions"],
    ),
    (
        "Get REST permissions",
        &[
            "get /api/rest-permissions",
            "get /api/rest-permissions/{id}",
        ],
        &["Query.restPermissions", "Query.restPermission"],
    ),
    (
        "Retire spec version",
        &[
            "post /api/graphql-specs/{id}/retirement",
            "post /api/openapi-specs/{id}/retirement",
        ],
        &["Mutation.retireGraphqlSpec", "Mutation.retireOpenapiSpec"],
    ),
    (
        "Effective permissions",
        &["get /api/users/{userId}/role-permissions"],
        &["Query.userRolePermissions"],
    ),
    (
        "Create upstream",
        &["post /api/upstreams"],
        &["Mutation.createUpstream"],
    ),
    (
        "Get, list upstreams",
        &["get /api/upstreams/{id}", "get /api/upstreams"],
        &["Query.upstream", "Query.upstreams"],
    ),
    (
        "Update upstream",
        &["patch /api/upstreams/{id}"],
        &["Mutation.updateUpstream"],
    ),
    (
        "Delete upstream",
        &["delete /api/upstreams/{id}"],
        &["Mutation.deleteUpstream"],
    ),
    (
        "Create route",
        &["post /api/routes"],
        &["Mutation.createRoute"],
    ),
    (
        "Get, list routes",
        &["get /api/routes/{id}", "get /api/routes"],
        &["Query.route", "Query.routes"],
    ),
    (
        "Update route",
        &["patch /api/routes/{id}"],
        &["Mutation.updateRoute"],
    ),
    (
        "Delete route",
        &["delete /api/routes/{id}"],
        &["Mutation.deleteRoute"],
    ),
    (
        "Get route configuration",
        &["get /api/route-configurations/{host}"],
        &["Query.routeConfiguration"],
    ),
    (
        "Apply route configuration",
        &["put /api/route-configurations/{host}"],
        &["Mutation.applyRouteConfiguration"],
    ),
    (
        "Create rate policy",
        &["post /api/rate-policies"],
        &["Mutation.createRatePolicy"],
    ),
    (
        "Get, list rate policies",
        &["get /api/rate-policies/{id}", "get /api/rate-policies"],
        &["Query.ratePolicy", "Query.ratePolicies"],
    ),
    (
        "Update rate policy",
        &["patch /api/rate-policies/{id}"],
        &["Mutation.updateRatePolicy"],
    ),
    (
        "Delete rate policy",
        &["delete /api/rate-policies/{id}"],
        &["Mutation.deleteRatePolicy"],
    ),
    (
        "Register trusted document",
        &["put /api/trusted-documents/{hash}"],
        &["Mutation.registerTrustedDocument"],
    ),
    (
        "List trusted documents",
        &["get /api/trusted-documents"],
        &["Query.trustedDocuments"],
    ),
    (
        "Remove trusted document",
        &["delete /api/trusted-documents/{hash}"],
        &["Mutation.removeTrustedDocument"],
    ),
    (
        "Register subgraph",
        &["put /api/subgraphs/{service}"],
        &["Mutation.registerSubgraph"],
    ),
    (
        "List subgraphs",
        &["get /api/subgraphs"],
        &["Query.subgraphs"],
    ),
    (
        "Remove subgraph",
        &["delete /api/subgraphs/{service}"],
        &["Mutation.removeSubgraph"],
    ),
    (
        "Revoke sessions",
        &["post /api/session-revocations"],
        &["Mutation.revokeSessions"],
    ),
    (
        "Set global token cut-off",
        &["post /api/global-token-cutoffs"],
        &["Mutation.setGlobalTokenCutoff"],
    ),
    (
        "Get, list session revocations",
        &[
            "get /api/session-revocations/{id}",
            "get /api/session-revocations",
        ],
        &["Query.sessionRevocation", "Query.sessionRevocations"],
    ),
    (
        "Get user token cut-off",
        &["get /api/users/{userId}/token-cutoff"],
        &["Query.userTokenCutoff"],
    ),
    (
        "Get global token cut-off",
        &["get /api/global-token-cutoffs/current"],
        &["Query.globalTokenCutoff"],
    ),
    (
        "Policy propagation status",
        &["get /api/policy-status"],
        &["Query.policyStatus"],
    ),
    (
        "Wait for a policy version to propagate",
        &["get /api/policy-versions/{version}/propagation"],
        &["Query.policyVersionPropagation"],
    ),
    (
        "Resync policy state",
        &["post /api/policy-resyncs"],
        &["Mutation.resyncPolicy"],
    ),
    (
        "Get, list bulk operations",
        &["get /api/bulk-operations/{id}", "get /api/bulk-operations"],
        &["Query.bulkOperation", "Query.bulkOperations"],
    ),
    (
        "Query access decisions",
        &[
            "get /api/access-decisions",
            "get /api/access-decisions/{id}",
        ],
        &["Query.accessDecisions", "Query.accessDecision"],
    ),
    (
        "Query security audit",
        &[
            "get /api/security-audit-events",
            "get /api/security-audit-events/{id}",
        ],
        &["Query.securityAuditEvents", "Query.securityAuditEvent"],
    ),
    (
        "Verify audit chain",
        &["get /api/security-audit-events/chain-verification"],
        &["Query.securityAuditChainVerification"],
    ),
];

#[test]
fn every_capability_of_the_api_surface_summary_has_its_rest_and_its_graphql_operation() {
    let json = json_document();
    let sdl = graphql_sdl();
    for (capability, rest, graphql) in CAPABILITIES {
        assert!(!rest.is_empty() && !graphql.is_empty(), "{capability}");
        for operation in rest {
            let (method, path) = operation.split_once(' ').unwrap();
            assert!(
                json["paths"][path][method].is_object(),
                "{capability}: {operation}"
            );
        }
        for coordinate in graphql {
            let (type_name, field) = coordinate.split_once('.').unwrap();
            assert!(
                fields_of(&sdl, type_name).iter().any(|name| name == field),
                "{capability}: {coordinate}"
            );
        }
    }
}

#[test]
fn the_fields_of_a_type_are_read_from_the_two_space_lines_of_its_block() {
    let sdl = "type A {\n  \"text\"\n  first(\n    \"arg\"\n    after: String\n  ): Int\n  second_one: String\n}\ntype B {\n  other: Int\n}";

    assert_eq!(fields_of(sdl, "A"), ["first", "second_one"]);
    assert_eq!(fields_of(sdl, "B"), ["other"]);
    assert_eq!(fields_of(sdl, "C"), Vec::<String>::new());
}
