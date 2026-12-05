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
