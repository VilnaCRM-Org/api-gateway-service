Feature: IAM subgraph registrations
  In order to let a service join the supergraph
  As an administrator
  I want to register and remove subgraphs over REST or GraphQL, recomposing the supergraph in the same change

  Scenario: Registering a subgraph with an active Federation v2 SDL recomposes the supergraph and the GraphQL twins answer the same
    Given a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/graphql-specs" with body:
      """
      {"service": "stub", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"id\", resolvable: false) {\n  id: ID!\n}\n"}
      """
    Then the response status code should be 201
    When POST request is sent to "/api/graphql-specs/{id}/permissions" with body:
      """
      {}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/iam" with body:
      """
      {"routingUrl": "http://iam-control:8080/graphql"}
      """
    Then the response status code should be 200
    And the active supergraph should compose the subgraph "iam"
    And the active supergraph should not compose the subgraph "stub"
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 200
    And the JSON pointer "/service" should equal "stub"
    And the JSON pointer "/routingUrl" should equal "http://federation-stub:4001/graphql"
    And the JSON pointer "/createdAt" should be present
    And the JSON pointer "/updatedAt" should be present
    And the service "stub" should be registered with the routing URL "http://federation-stub:4001/graphql"
    And the active supergraph should compose the subgraph "iam"
    And the active supergraph should compose the subgraph "stub"
    And the active supergraph should route to "http://federation-stub:4001/graphql"
    And the active supergraph should be stored in the current policy version
    And the audit log should hold 1 committed "subgraph.register" record for the subgraph "stub"
    When the GraphQL operation is sent:
      """
      mutation { registerSubgraph(input: {service: "stub", routingUrl: "http://federation-stub:4001/graphql"}) { service routingUrl upstreamId path createdAt updatedAt } }
      """
    Then the GraphQL response should have no errors
    And the REST and GraphQL subgraph registrations should be the same
    And the audit log should hold 1 committed "subgraph.register" record for the subgraph "stub"
    When the GraphQL operation is sent:
      """
      mutation { registerSubgraph(input: {service: "stub", routingUrl: "http://stub-v2:4001/graphql"}) { service routingUrl } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/registerSubgraph/routingUrl" should equal "http://stub-v2:4001/graphql"
    And the active supergraph should route to "http://stub-v2:4001/graphql"
    And the active supergraph should be stored in the current policy version
    When GET request is sent to "/api/subgraphs?limit=10"
    Then the response status code should be 200
    And the JSON pointer "/items/0/service" should equal "iam"
    And the JSON pointer "/items/1/service" should equal "stub"
    When the GraphQL operation is sent:
      """
      query { subgraphs(first: 1) { items { service } nextCursor } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/subgraphs/items/0/service" should equal "iam"
    And the JSON pointer "/data/subgraphs/nextCursor" should equal "iam"

  Scenario: Removing a subgraph over REST or GraphQL recomposes the supergraph without it
    Given a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/graphql-specs" with body:
      """
      {"service": "stub", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"id\", resolvable: false) {\n  id: ID!\n}\n"}
      """
    Then the response status code should be 201
    When POST request is sent to "/api/graphql-specs/{id}/permissions" with body:
      """
      {}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/iam" with body:
      """
      {"routingUrl": "http://iam-control:8080/graphql"}
      """
    Then the response status code should be 200
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 200
    And the active supergraph should compose the subgraph "stub"
    When DELETE request is sent to "/api/subgraphs/stub"
    Then the response status code should be 200
    And the JSON pointer "/service" should equal "stub"
    And the service "stub" should not be registered as a subgraph
    And the active supergraph should compose the subgraph "iam"
    And the active supergraph should not compose the subgraph "stub"
    And the active supergraph should be stored in the current policy version
    And the audit log should hold 1 committed "subgraph.remove" record for the subgraph "stub"
    When DELETE request is sent to "/api/subgraphs/stub"
    Then the response status code should be 404
    And the response header "content-type" should contain "application/problem+json"
    When the GraphQL operation is sent:
      """
      mutation { removeSubgraph(input: {service: "iam"}) { service } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/removeSubgraph/service" should equal "iam"
    And the service "iam" should not be registered as a subgraph
    And the active supergraph should compose the subgraph "iam"
    And the audit log should hold 1 committed "subgraph.remove" record for the subgraph "iam"

  Scenario: A registration whose recomposition fails is refused and changes nothing
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/subgraphs/iam" with body:
      """
      {"routingUrl": "http://iam-control:8080/graphql"}
      """
    Then the response status code should be 200
    And the store should hold 1 supergraph
    When POST request is sent to "/api/graphql-specs" with body:
      """
      {"service": "stub", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"name\", resolvable: false) {\n  name: String!\n}\n"}
      """
    Then the response status code should be 201
    When POST request is sent to "/api/graphql-specs/{id}/permissions" with body:
      """
      {}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 422
    And the response header "content-type" should contain "application/problem+json"
    And the JSON pointer "/type" should equal "/problems/supergraph-composition-failed"
    And the JSON pointer "/errors/0/code" should equal "KEY_MISMATCH"
    And the JSON pointer "/errors/0/coordinate" should equal "Role"
    And the JSON pointer "/errors/0/subgraphs/0" should equal "iam"
    And the JSON pointer "/errors/0/subgraphs/1" should equal "stub"
    When the GraphQL operation is sent:
      """
      mutation { registerSubgraph(input: {service: "stub", routingUrl: "http://federation-stub:4001/graphql"}) { service } }
      """
    Then the GraphQL error code should be "VALIDATION_FAILED"
    And the JSON pointer "/errors/0/extensions/errors/0/code" should equal "KEY_MISMATCH"
    And the service "stub" should not be registered as a subgraph
    And the store should hold 1 supergraph
    And the active supergraph should compose the subgraph "iam"
    And the active supergraph should not compose the subgraph "stub"
    And the audit log should hold 0 committed "subgraph.register" records for the subgraph "stub"
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "ftp://federation-stub/graphql"}
      """
    Then the response status code should be 422
    And the response body should contain "/problems/validation-failed"
    And the response body should contain "routingUrl"

  Scenario: The read key lists subgraphs but cannot register or remove one, and no token is unauthenticated
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/subgraphs/iam" with body:
      """
      {"routingUrl": "http://iam-control:8080/graphql"}
      """
    Then the response status code should be 200
    Given an assignable role "Subgraph reader"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:subgraph:read"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-subgraph-reader"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-subgraph-reader" through its assigned roles
    When GET request is sent to "/api/subgraphs"
    Then the response status code should be 200
    And the JSON pointer "/items/0/service" should equal "iam"
    When the GraphQL operation is sent:
      """
      query { subgraphs { items { service } } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/subgraphs/items/0/service" should equal "iam"
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When DELETE request is sent to "/api/subgraphs/iam"
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When the GraphQL operation is sent:
      """
      mutation { registerSubgraph(input: {service: "stub", routingUrl: "http://federation-stub:4001/graphql"}) { service } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    When the GraphQL operation is sent:
      """
      mutation { removeSubgraph(input: {service: "iam"}) { service } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    Given a caller presenting a token signed by an unknown key
    When GET request is sent to "/api/subgraphs"
    Then the response status code should be 401
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 401
    When DELETE request is sent to "/api/subgraphs/iam"
    Then the response status code should be 401
    And the service "iam" should be registered with the routing URL "http://iam-control:8080/graphql"
    And the service "stub" should not be registered as a subgraph
    And the audit log should hold 0 committed "subgraph.register" records for the subgraph "stub"
    And the audit log should hold 0 committed "subgraph.remove" records for the subgraph "iam"

  Scenario: A subgraph bound to a gateway upstream answers its binding over REST and GraphQL and an unbound one answers null
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 200
    And the JSON pointer "/upstreamId" should be null
    And the JSON pointer "/path" should be null
    When the GraphQL operation is sent:
      """
      query { subgraphs(first: 10) { items { service upstreamId path } } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/subgraphs/items/0/service" should equal "stub"
    And the JSON pointer "/data/subgraphs/items/0/upstreamId" should be null
    And the JSON pointer "/data/subgraphs/items/0/path" should be null
    When POST request is sent to "/api/upstreams" with body:
      """
      {"name": "federation-stub", "namespace": "platform", "service": "federation-stub", "catalogService": "stub", "port": 4001, "protocol": "http1"}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql", "upstreamId": "{id}"}
      """
    Then the response status code should be 200
    And the JSON pointer "/upstreamId" should equal the remembered id
    And the JSON pointer "/path" should equal "/graphql"
    And the service "stub" should be bound to the remembered upstream at "/graphql"
    And the audit log should hold 2 committed "subgraph.register" records for the subgraph "stub"
    When GET request is sent to "/api/subgraphs?limit=10"
    Then the response status code should be 200
    And the JSON pointer "/items/0/upstreamId" should equal the remembered id
    And the JSON pointer "/items/0/path" should equal "/graphql"
    When the GraphQL operation is sent:
      """
      mutation { registerSubgraph(input: {service: "stub", routingUrl: "http://federation-stub:4001/graphql", upstreamId: "{id}", path: "/api/graphql"}) { service upstreamId path } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/registerSubgraph/upstreamId" should equal the remembered id
    And the JSON pointer "/data/registerSubgraph/path" should equal "/api/graphql"
    When the GraphQL operation is sent:
      """
      query { subgraphs(first: 10) { items { service upstreamId path } } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/subgraphs/items/0/upstreamId" should equal the remembered id
    And the JSON pointer "/data/subgraphs/items/0/path" should equal "/api/graphql"
    And the service "stub" should be bound to the remembered upstream at "/api/graphql"

  Scenario: A subgraph binding to an unknown upstream or with a path that is not absolute is refused naming the field
    Given a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/upstreams" with body:
      """
      {"name": "federation-stub", "namespace": "platform", "service": "federation-stub", "catalogService": "stub", "port": 4001, "protocol": "http1"}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql", "upstreamId": "0190f2a8-7b3c-7d4e-8f10-1234567890ff"}
      """
    Then the response status code should be 422
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "/problems/validation-failed"
    And the JSON pointer "/violations/0/propertyPath" should equal "upstreamId"
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql", "upstreamId": "{id}", "path": "graphql"}
      """
    Then the response status code should be 422
    And the response header "content-type" should contain "application/problem+json"
    And the JSON pointer "/violations/0/propertyPath" should equal "path"
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql", "path": "/graphql"}
      """
    Then the response status code should be 422
    And the JSON pointer "/violations/0/propertyPath" should equal "path"
    When the GraphQL operation is sent:
      """
      mutation { registerSubgraph(input: {service: "stub", routingUrl: "http://federation-stub:4001/graphql", upstreamId: "0190f2a8-7b3c-7d4e-8f10-1234567890ff"}) { service } }
      """
    Then the JSON pointer "/errors/0/extensions/code" should equal "VALIDATION_FAILED"
    And the service "stub" should not be registered as a subgraph
    And the audit log should hold 0 committed "subgraph.register" records for the subgraph "stub"

  Scenario: A subgraph binding is published with the supergraph and keeps its upstream from being deleted
    Given a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/graphql-specs" with body:
      """
      {"service": "stub", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"id\", resolvable: false) {\n  id: ID!\n}\n"}
      """
    Then the response status code should be 201
    When POST request is sent to "/api/graphql-specs/{id}/permissions" with body:
      """
      {}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/iam" with body:
      """
      {"routingUrl": "http://iam-control:8080/graphql"}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/upstreams" with body:
      """
      {"name": "federation-stub", "namespace": "platform", "service": "federation-stub", "catalogService": "stub", "port": 4001, "protocol": "http1"}
      """
    Then the response status code should be 201
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql", "upstreamId": "{id}", "path": "/api/graphql"}
      """
    Then the response status code should be 200
    And the active supergraph should compose the subgraph "stub"
    And the supergraph manifest of the current policy version should bind the graph "STUB" to the remembered upstream at "/api/graphql"
    And the supergraph manifest of the current policy version should not bind the graph "IAM"
    Given the If-Match header '"1"'
    When DELETE request is sent to "/api/upstreams/{id}"
    Then the response status code should be 409
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "/problems/bound-to-subgraph"
    And the response body should contain "The subgraphs stub are bound to this upstream"
    When the GraphQL operation is sent:
      """
      mutation { deleteUpstream(input: {id: "{id}", expectedVersion: 1}) { id } }
      """
    Then the GraphQL error code should be "CONFLICT"
    And the outbox should hold 0 "iam.upstream.deleted" events
    When PUT request is sent to "/api/subgraphs/stub" with body:
      """
      {"routingUrl": "http://federation-stub:4001/graphql"}
      """
    Then the response status code should be 200
    And the supergraph manifest of the current policy version should not bind the graph "STUB"
    Given the If-Match header '"1"'
    When DELETE request is sent to "/api/upstreams/{id}"
    Then the response status code should be 204
