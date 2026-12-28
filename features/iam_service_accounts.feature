Feature: Workloads of the cluster as callers of IAM
  In order to register the routes of a service from its own release without a stored secret
  As the owner of a service
  I want the listed Kubernetes ServiceAccount of its release Job to change the routes of that service and nothing else

  Background:
    Given a caller authenticated as the bootstrapped administrator
    And the first administrator is bootstrapped
    And an upstream exists with name "core" of the catalogue service "core"
    And an upstream exists with name "billing" of the catalogue service "billing"
    And the ServiceAccount "system:serviceaccount:core:route" is the route registrar of the service "core"

  Scenario: The listed account registers the routes of its service
    Given a caller presenting the token of the ServiceAccount "system:serviceaccount:core:route"
    When GET request is sent to "/api/route-configurations/app.example.test"
    Then the response status code should be 200
    Given the If-Match header is the ETag of the last response
    When PUT request is sent to "/api/route-configurations/app.example.test" for the upstream "core" with body:
      """
      {"routes": [{"methods": ["GET"], "pathPattern": "/a", "service": "core", "upstreamId": "UPSTREAM"}]}
      """
    Then the response status code should be 200
    And the routes of the host "app.example.test" should number 1

  Scenario: The listed account cannot register the routes of another service
    Given a caller presenting the token of the ServiceAccount "system:serviceaccount:core:route"
    When GET request is sent to "/api/route-configurations/app.example.test"
    Then the response status code should be 200
    Given the If-Match header is the ETag of the last response
    When PUT request is sent to "/api/route-configurations/app.example.test" for the upstream "billing" with body:
      """
      {"routes": [{"methods": ["GET"], "pathPattern": "/a", "service": "billing", "upstreamId": "UPSTREAM"}]}
      """
    Then the response status code should be 403
    And the routes of the host "app.example.test" should number 0

  Scenario Outline: The listed account registers only the routes that were reviewed for its service
    Given a caller presenting the token of the ServiceAccount "system:serviceaccount:core:route"
    When GET request is sent to "/api/route-configurations/app.example.test"
    Then the response status code should be 200
    Given the If-Match header is the ETag of the last response
    When PUT request is sent to "/api/route-configurations/app.example.test" for the upstream "core" with body:
      """
      {"routes": [{"methods": ["POST"], "pathPattern": "<path>", "service": "core", "upstreamId": "UPSTREAM", "anonymous": <anonymous>}]}
      """
    Then the response status code should be <status>
    And the routes of the host "app.example.test" should number <routes>

    Examples:
      | path      | anonymous | status | routes |
      | /a/signin | true      | 200    | 1      |
      | /a/import | false     | 200    | 1      |
      | /a/import | true      | 403    | 0      |
      | /b        | false     | 403    | 0      |

  Scenario: An account that is not listed is not authenticated
    Given a caller presenting the token of the ServiceAccount "system:serviceaccount:billing:route"
    When GET request is sent to "/api/route-configurations/app.example.test"
    Then the response status code should be 401
