@federation
Feature: The federated GraphQL endpoint end to end in the compose stack
  In order to guard the federated flow against the real router
  As a maintainer
  I want POST /graphql of the public gateway listener answered through Hive Router over the IAM and stub subgraphs

  # Runs only with `--tags @federation`, against the compose stack that scripts/federation-seed.sh seeded (the job
  # federation-e2e-tests, with docker-compose.federation-e2e.yml for the gateway without the router bypass); the
  # default run leaves these scenarios out. Every scenario is @serial: the stub's call counter, the gateways'
  # supergraph hash and their counts of forwarded federated requests are shared by the whole stack.

  @serial
  Scenario: A federated query that joins the stub and IAM subgraphs answers 200 without errors
    When the federation reader posts to the federated stack route:
      """
      {"query": "{ projects { name ownerRole { name } } }"}
      """
    Then the response status code should be 200
    And every project of the federated answer should carry its name and the name of its owner role
    And the JSON pointer "/errors" should be absent

  @serial
  Scenario: A federated request without a token is refused 401 and never reaches the stub subgraph
    Given the call count of the stub subgraph is remembered
    When a client without a token posts to the federated stack route:
      """
      {"query": "{ projects { name ownerRole { name } } }"}
      """
    Then the response status code should be 401
    And the response header "content-type" should contain "application/problem+json"
    And the call count of the stub subgraph should be unchanged

  @serial
  Scenario: A token whose session was revoked is refused 401
    When the holder of the revocable session posts to the federated stack route:
      """
      {"query": "{ projects { name ownerRole { name } } }"}
      """
    Then the response status code should be 200
    When the administrator revokes the revocable session in IAM
    And the holder of the revocable session posts to the federated stack route until it is refused 401 within 15 seconds:
      """
      {"query": "{ projects { name ownerRole { name } } }"}
      """
    Then the response status code should be 401
    And the response header "content-type" should contain "application/problem+json"

  @serial
  Scenario: A token that lacks gql:stub:Project.name is refused 403 with no data of that field
    Given the call count of the stub subgraph is remembered
    When a subject without the stub's keys posts to the federated stack route:
      """
      {"query": "{ projects { name ownerRole { name } } }"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "/problems/permission_missing"
    And the JSON pointer "/data" should be absent
    And the response body should not contain "Federated gateway"
    And the call count of the stub subgraph should be unchanged

  @serial
  Scenario: A stub SDL that does not compose is refused 422 and the gateway keeps its supergraph
    Given the supergraph hash on the gateway's metrics is remembered
    When the administrator uploads a stub SDL whose Role key differs from IAM's
    And the administrator activates the uploaded stub SDL
    Then the response status code should be 422
    And the response header "content-type" should contain "application/problem+json"
    And the JSON pointer "/type" should equal "/problems/supergraph-composition-failed"
    And the JSON pointer "/errors/0/code" should equal "KEY_MISMATCH"
    And the JSON pointer "/errors/0/coordinate" should equal "Role"
    And the supergraph hash on the gateway's metrics should be unchanged 2 seconds later

  @serial
  Scenario: The stack answers its liveness probes
    When GET /ping is sent to the IAM control plane of the stack
    Then the response status code should be 200
    When GET /ping is sent to the probe listener of the stack gateway
    Then the response status code should be 200

  # Story 7.6: trusted documents against the real router.
  @serial
  Scenario: A federated query registered as a trusted document answers its hash with the data of the inline query
    Given the administrator registers the federated query as a trusted document:
      """
      query TrustedProjects { projects { name ownerRole { name } } }
      """
    When the federation reader posts the trusted document inline to the federated stack route
    Then the response status code should be 200
    And the JSON pointer "/errors" should be absent
    When the federation reader posts only the hash of the trusted document to the federated stack route until it answers 200 within 15 seconds
    Then the response status code should be 200
    And the JSON pointer "/errors" should be absent
    And the data of the answer should equal the data of the inline answer

  @serial
  Scenario: An unregistered persisted-query hash is refused 400 and never reaches the stub subgraph
    Given the call count of the stub subgraph is remembered
    When the federation reader posts to the federated stack route:
      """
      {"extensions": {"persistedQuery": {"version": 1, "sha256Hash": "0000000000000000000000000000000000000000000000000000000000000000"}}}
      """
    Then the response status code should be 400
    And the response header "content-type" should contain "application/problem+json"
    And the JSON pointer "/type" should equal "/problems/persisted_query_not_found"
    And the call count of the stub subgraph should be unchanged

  @serial
  Scenario: A trusted-documents-only federated route refuses an inline query 403 and answers a registered hash
    Given the call count of the stub subgraph is remembered
    When the federation reader posts to the trusted-documents-only stack route:
      """
      {"query": "{ projects { name ownerRole { name } } }"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the JSON pointer "/type" should equal "/problems/trusted_document_required"
    And the call count of the stub subgraph should be unchanged
    Given the administrator registers the federated query as a trusted document:
      """
      query TrustedProjects { projects { name ownerRole { name } } }
      """
    When the federation reader posts only the hash of the trusted document to the trusted-documents-only stack route until it answers 200 within 15 seconds
    Then the response status code should be 200
    And the JSON pointer "/errors" should be absent

  # Story 8.7: the router bypass answers as the router does. The gateway with the bypass is `iam-gateway`, the one
  # without it `iam-gateway-nobypass` (GATEWAY_FEDERATION_BYPASS=false), each with its own router sidecar.
  @serial
  Scenario: A query the stub answers alone has the same answer through the router bypass and through the router
    Given the federated request counts of both stack gateways are remembered
    When the federation reader posts to the federated stack route with and without the router bypass:
      """
      {"query": "{ projects { id name } }"}
      """
    Then the response status code should be 200
    And both answers should have the same status, data and errors
    And the gateway with the router bypass should have counted 1 more bypass and 0 more router requests
    And the gateway without the router bypass should have counted 0 more bypass and 1 more router requests

  @serial
  Scenario: A GraphQL error of the stub has the same errors through the router bypass and through the router
    Given the federated request counts of both stack gateways are remembered
    When the federation reader posts to the federated stack route with and without the router bypass:
      """
      {"query": "{ projectReport }"}
      """
    Then both answers should have the same status and errors by message, path and extensions code
    And the JSON pointer "/errors/0/message" should equal "Unexpected error"
    And the JSON pointer "/errors/0/extensions/code" should equal "REPORT_UNAVAILABLE"
    And the JSON pointer "/errors/0/extensions/service" should equal "stub"
    And the gateway with the router bypass should have counted 1 more bypass and 0 more router requests
    And the gateway without the router bypass should have counted 0 more bypass and 1 more router requests
