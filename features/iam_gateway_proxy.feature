@gateway
Feature: Gateway request forwarding
  In order to protect a service without changing what it returns
  As a customer of a VilnaCRM service
  I want my authorized request forwarded to the upstream of the route and its response relayed unchanged

  Scenario: The response of the upstream is relayed unchanged to a subject holding the key of the route
    Given a gateway route "GET /api/users/{id}" of the host "api.example.test" for the service "users" guarded by the key "rest:users:GET /api/users/{}"
    And the gateway subject "customer" holds the key "rest:users:GET /api/users/{}"
    When the gateway subject "customer" sends GET request to "/api/users/42" through the gateway
    Then the response status code should be 201
    And the response header "x-upstream" should contain "yes"
    And the response body should contain "upstream got 0 bytes"
    And the fake upstream should have received 1 request

  Scenario: A subject without the IAM key is refused by the gateway and the administrator reaches iam-control
    Given a gateway route "GET /api/roles" of the host "iam.example.test" for the service "iam" guarded by the key "rest:iam:GET /api/roles"
    And the gateway subject "service" holds no key
    And the gateway subject "administrator" holds the key "rest:iam:GET /api/roles"
    When the gateway subject "service" sends GET request to "/api/roles" through the gateway
    Then the response status code should be 403
    And the fake upstream should have received 0 requests
    When the gateway subject "administrator" sends GET request to "/api/roles" through the gateway
    Then the response status code should be 201
    And the fake upstream should have received 1 request

  Scenario: A browser of the CRM origin writes to a route of IAM's management API with the session cookie
    Given a gateway route "POST /api/roles" of the host "iam.example.test" for the service "iam" guarded by the key "rest:iam:POST /api/roles"
    And the gateway route allows the origin "https://crm.example.test" with credentials
    And the gateway subject "administrator" holds the key "rest:iam:POST /api/roles"
    When the gateway subject "administrator" sends POST request to "/api/roles" through the gateway from the origin "https://crm.example.test" with the session cookie
    Then the response status code should be 201
    And the response header "access-control-allow-origin" should contain "https://crm.example.test"
    And the fake upstream should have received 1 request
    When the gateway subject "administrator" sends POST request to "/api/roles" through the gateway from the origin "https://evil.example.test" with the session cookie
    Then the response status code should be 403
    And the fake upstream should have received 1 request

  Scenario: The bootstrapped administrator creates a role through the gateway built from the bootstrapped state
    Given the first administrator is bootstrapped with the IAM host "iam.example.test"
    When the bootstrapped administrator sends POST request to "/api/roles" of the host "iam.example.test" through the gateway built from the state rows with body:
      """
      {"name": "Gateway administrator", "description": "Created through the gateway."}
      """
    Then the response status code should be 201
    And the response header "location" should contain "/api/roles/"
    And the JSON pointer "/name" should equal "Gateway administrator"
    And the role "Gateway administrator" should be stored once

  Scenario: The federation fields of IAM's subgraph are refused on the IAM host through the gateway
    Given the first administrator is bootstrapped with the IAM host "iam.example.test"
    When the bootstrapped administrator sends POST request to "/api/graphql" of the host "iam.example.test" through the gateway built from the state rows with body:
      """
      {"query": "{ _service { sdl } }"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When the bootstrapped administrator sends POST request to "/api/graphql" of the host "iam.example.test" through the gateway built from the state rows with body:
      """
      {"query": "query($r: [_Any!]!) { _entities(representations: $r) { ... on Role { id name } } }", "variables": {"r": [{"__typename": "Role", "id": "0190f2a8-7b3c-7d4e-8f10-1234567890cd"}]}}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
