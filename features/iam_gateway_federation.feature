@gateway
Feature: Federated GraphQL requests through the gateway
  In order to keep the security guarantees of the gateway on the federated graph
  As a frontend developer
  I want POST /graphql authenticated, limited and authorized by the gateway before it reaches the router

  Scenario: An allowed federated query reaches the router with its body and identity over one connection
    Given a federated gateway route whose subject holds the key "gql:stub:*"
    When the federated subject posts to the federated route:
      """
      {"query": "{ projects { name } }"}
      """
    Then the response status code should be 200
    And the response body should contain "projects"
    When the federated subject posts to the federated route:
      """
      {"query": "{ projects { name } }"}
      """
    Then the response status code should be 200
    And the fake router should have received 2 requests
    And every request of the fake router carried the original body, the identity headers and the bearer token over one connection:
      """
      {"query": "{ projects { name } }"}
      """

  Scenario: A denied federated query is refused by the gateway and never reaches the router
    Given a federated gateway route whose subject holds no key
    When the federated subject posts to the federated route:
      """
      {"query": "{ projects { name } }"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "/problems/permission_missing"
    And the fake router should have received 0 requests

  Scenario: A federated request without a token is refused 401 and never reaches the router
    Given a federated gateway route whose subject holds the key "gql:stub:*"
    When a client without a token posts to the federated route:
      """
      {"query": "{ projects { name } }"}
      """
    Then the response status code should be 401
    And the response header "content-type" should contain "application/problem+json"
    And the fake router should have received 0 requests

  Scenario: A federated subscription is refused and never reaches the router
    Given a federated gateway route whose subject holds the key "gql:stub:*"
    When the federated subject posts to the federated route:
      """
      {"query": "subscription { projectChanged { name } }"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the fake router should have received 0 requests

  Scenario: A federated persisted query is resolved to its trusted document before it reaches the router
    Given a federated gateway route whose subject holds the key "gql:stub:*"
    When the federated subject posts to the trusted-only federated route:
      """
      {"variables": {"first": 2}, "extensions": {"persistedQuery": {"version": 1, "sha256Hash": "cd6a30294c5d107c0c8bd37fab041ef859351496f25b2717b36a10ddc61a7b35"}}}
      """
    Then the response status code should be 200
    And the fake router should have received 1 request
    And the last request of the fake router carried the JSON body:
      """
      {"variables": {"first": 2}, "query": "{ projects { name } }"}
      """

  Scenario: A federated persisted query with an unknown hash is refused 400 and never reaches the router
    Given a federated gateway route whose subject holds the key "gql:stub:*"
    When the federated subject posts to the federated route:
      """
      {"extensions": {"persistedQuery": {"version": 1, "sha256Hash": "0000000000000000000000000000000000000000000000000000000000000000"}}}
      """
    Then the response status code should be 400
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "/problems/persisted_query_not_found"
    And the fake router should have received 0 requests

  Scenario: An inline federated query on a trusted-only route is refused 403 and never reaches the router
    Given a federated gateway route whose subject holds the key "gql:stub:*"
    When the federated subject posts to the trusted-only federated route:
      """
      {"query": "{ projects { name } }"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "/problems/trusted_document_required"
    And the fake router should have received 0 requests
