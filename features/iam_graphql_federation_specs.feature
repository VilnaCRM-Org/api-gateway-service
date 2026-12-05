Feature: IAM GraphQL specifications of Federation v2 subgraphs
  In order to let a service join the supergraph with the SDL it already publishes
  As the delivery pipeline of a service
  I want IAM to accept a Federation v2 subgraph SDL as a GraphQL specification and derive its keys

  Scenario: A Federation v2 subgraph SDL is uploaded and its activation derives the keys of its entities
    Given a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/graphql-specs" with body:
      """
      {"service": "stub", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.3\", import: [\"@key\", \"@shareable\", \"@external\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  name: String!\n}\n"}
      """
    Then the response status code should be 201
    And the JSON pointer "/service" should equal "stub"
    And the JSON pointer "/status" should equal "draft"
    And the JSON pointer "/coordinateCount" should equal the number 3
    And the response body should contain "Project.name"
    When POST request is sent to "/api/graphql-specs/{id}/permissions" with body:
      """
      {}
      """
    Then the response status code should be 201
    And the JSON pointer "/status" should equal "active"
    And the response body should contain "gql:stub:Project.name"
    And the response body should contain "gql:stub:Project.id"
    And the response body should contain "gql:stub:Query.projects"

  Scenario: IAM serves its own schema as a Federation v2 subgraph with Role keyed by id
    Given a caller authenticated as the bootstrapped administrator
    When the GraphQL operation is sent:
      """
      { _service { sdl } }
      """
    Then the GraphQL response should have no errors
    And the response body should contain "https://specs.apollo.dev/federation/v2.5"
    And the response body should contain "type Role @key(fields: "
    When the GraphQL operation is sent:
      """
      { _entities(representations: [{__typename: "Role", id: "0190f2a8-7b3c-7d4e-8f10-1234567890cd"}]) { ... on Role { id } } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/_entities/0" should be null
