Feature: IAM composes the supergraph when a registered subgraph's GraphQL version is activated
  In order to keep the active supergraph composable
  As an operator of the federated GraphQL endpoint
  I want IAM to refuse the activation of a subgraph SDL that does not compose and change nothing

  Scenario: A stub version whose Role key differs from IAM's is refused and the supergraph stays
    Given a caller authenticated as the bootstrapped administrator
    And the service "iam" is registered as a subgraph
    And the service "stub" is registered as a subgraph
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
    And the active supergraph should compose the subgraph "iam"
    And the active supergraph should compose the subgraph "stub"
    And the policy version and the active supergraph should be those of the last activation
    And the catalogue of the service "stub" should hold 6 active GraphQL permissions
    When POST request is sent to "/api/graphql-specs" with body:
      """
      {"service": "stub", "sdl": "extend schema @link(url: \"https://specs.apollo.dev/federation/v2.5\", import: [\"@key\"])\n\ntype Query {\n  projects: [Project!]!\n}\n\ntype Project @key(fields: \"id\") {\n  id: ID!\n  ownerRole: Role\n}\n\ntype Role @key(fields: \"name\", resolvable: false) {\n  name: String!\n}\n"}
      """
    Then the response status code should be 201
    When POST request is sent to "/api/graphql-specs/{id}/permissions" with body:
      """
      {}
      """
    Then the response status code should be 422
    And the response header "content-type" should contain "application/problem+json"
    And the JSON pointer "/type" should equal "/problems/supergraph-composition-failed"
    And the JSON pointer "/errors/0/code" should equal "KEY_MISMATCH"
    And the JSON pointer "/errors/0/coordinate" should equal "Role"
    And the JSON pointer "/errors/0/subgraphs/0" should equal "iam"
    And the JSON pointer "/errors/0/subgraphs/1" should equal "stub"
    And the policy version and the active supergraph should be those of the last activation
    And the catalogue of the service "stub" should hold 6 active GraphQL permissions
    When the GraphQL operation is sent:
      """
      mutation { createGraphqlPermissions(input: {id: "{id}"}) { id } }
      """
    Then the GraphQL error code should be "VALIDATION_FAILED"
    And the JSON pointer "/errors/0/extensions/errors/0/code" should equal "KEY_MISMATCH"
    And the JSON pointer "/errors/0/extensions/errors/0/coordinate" should equal "Role"
    And the policy version and the active supergraph should be those of the last activation
