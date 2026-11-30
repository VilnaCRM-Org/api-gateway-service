Feature: IAM reserved permission keys as role grants
  In order to delegate IAM rights through ordinary roles
  As an administrator
  I want a role to grant a reserved iam: key without a catalogue entry, under the escalation guards

  Scenario: A role that grants iam:upstream:credentials lets its service holder turn forwardCredentials on
    Given a caller authenticated as the bootstrapped administrator
    And an assignable role "Upstream operator"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/upstreams", "iam:route:core", "iam:upstream:credentials"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    And the outbox should hold 1 "iam.privileged_role.assigned" event
    Given an assignable role "Plain operator"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/upstreams", "iam:route:core"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-plain"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-ops" through its assigned roles
    When POST request is sent to "/api/upstreams" with body:
      """
      {"name": "core", "namespace": "platform", "service": "core-service", "catalogService": "core", "forwardCredentials": true, "port": 8080, "protocol": "h2c"}
      """
    Then the response status code should be 201
    And the JSON boolean at "/forwardCredentials" should be true
    Given a caller authenticated as the service "qa-plain" through its assigned roles
    When POST request is sent to "/api/upstreams" with body:
      """
      {"name": "core-b", "namespace": "platform", "service": "core-service", "catalogService": "core", "forwardCredentials": true, "port": 8080, "protocol": "h2c"}
      """
    Then the response status code should be 403
    And the audit log should hold 1 rejected "upstream.create" record with the reason "forward_credentials_forbidden" within one second
    When POST request is sent to "/api/upstreams" with body:
      """
      {"name": "core-b", "namespace": "platform", "service": "core-service", "catalogService": "core", "port": 8080, "protocol": "h2c"}
      """
    Then the response status code should be 201

  Scenario: A role that grants iam:route:anonymous lets its service holder create an anonymous route
    Given a caller authenticated as the bootstrapped administrator
    And an upstream exists with name "core" of the catalogue service "core"
    And an assignable role "Route operator"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/routes", "iam:route:core", "iam:route:anonymous"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given an assignable role "Plain router"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/routes", "iam:route:core"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-plain"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-ops" through its assigned roles
    When POST request is sent to "/api/routes" for the upstream "core" with body:
      """
      {"host": "app.example.test", "methods": ["GET"], "pathPattern": "/public", "service": "core", "upstreamId": "UPSTREAM", "anonymous": true}
      """
    Then the response status code should be 201
    And the JSON boolean at "/anonymous" should be true
    Given a caller authenticated as the service "qa-plain" through its assigned roles
    When POST request is sent to "/api/routes" for the upstream "core" with body:
      """
      {"host": "app.example.test", "methods": ["GET"], "pathPattern": "/other", "service": "core", "upstreamId": "UPSTREAM", "anonymous": true}
      """
    Then the response status code should be 403
    And the audit log should hold 1 rejected "route.create" record with the reason "anonymous_route_forbidden" within one second

  Scenario: A holder without iam:grant:iam cannot grant a reserved key over REST or GraphQL and the attempt is audited
    Given a caller authenticated as an administrator that lacks iam:grant:iam
    And an assignable role "Custom grantor"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:upstream:credentials"]}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "The caller lacks the permission this operation needs."
    And the response body should not contain "cannot be changed through the API"
    When the GraphQL operation is sent:
      """
      mutation { setRolePermissions(input: {id: "{role}", expectedVersion: 1, keys: ["iam:upstream:credentials"]}) { id } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the audit log should hold 1 escalation-denied "role.permissions.set" record within one second
    And the audit log should hold 0 committed "role.permissions.set" records
    And the outbox should hold 0 "iam.role_permissions.changed" events

  Scenario: A holder of iam:grant:iam cannot raise its own rights by editing a role it holds
    Given a caller authenticated as the bootstrapped administrator
    And an assignable role "Self grantor"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:PUT /api/roles/{}/permissions", "iam:grant:iam"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-ops" through its assigned roles
    And the If-Match header '"2"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:PUT /api/roles/{}/permissions", "iam:grant:iam", "iam:grant:*", "iam:grant:sensitive", "iam:revoke:global"]}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "The caller lacks the permission this operation needs."
    And the audit log should hold 1 escalation-denied "role.permissions.set" record within one second
    And the outbox should hold 1 "iam.role_permissions.changed" event

  Scenario: Adding a reserved key to a role that is already assigned alerts for its holder
    Given a caller authenticated as the bootstrapped administrator
    And an assignable role "Plain operator"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/upstreams"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    And the outbox should hold 0 "iam.privileged_role.assigned" events
    Given the If-Match header '"2"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/upstreams", "iam:upstream:credentials"]}
      """
    Then the response status code should be 200
    And the outbox should hold 1 "iam.privileged_role.assigned" event

  Scenario: An unknown iam: form is still refused as a validation error over REST and GraphQL
    Given a caller authenticated as the bootstrapped administrator
    And an assignable role "Custom grantor"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:audit:read", "iam:cache:flush"]}
      """
    Then the response status code should be 422
    And the response body should contain "keys[1]"
    When the GraphQL operation is sent:
      """
      mutation { setRolePermissions(input: {id: "{role}", expectedVersion: 1, keys: ["iam:cache:flush"]}) { id } }
      """
    Then the GraphQL error code should be "VALIDATION_FAILED"
    And the audit log should hold 0 committed "role.permissions.set" records

  Scenario: A caller whose role grants iam:validate:core validates for core only and one refused item refuses the batch
    Given a caller authenticated as the bootstrapped administrator
    And an assignable role "Core validator"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:validate:core"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-ops" through its assigned roles
    And a subject token of a user in session "e2e-reserved-grant-1"
    When POST request is sent to "/api/access-validations/batch" with body:
      """
      {"checks": [{"credential": "{token}", "service": "core", "permissions": ["rest:core:GET /items"], "requestId": "batch-own"}, {"credential": "{token}", "service": "payment", "permissions": ["rest:payment:GET /items"], "requestId": "batch-other"}]}
      """
    Then the response status code should be 403
    And the audit log should hold 1 forbidden "access.validate_batch" record within one second
    When POST request is sent to "/api/access-validations/batch" with body:
      """
      {"checks": [{"credential": "{token}", "service": "core", "permissions": ["rest:core:GET /items"], "requestId": "batch-own-only"}]}
      """
    Then the response status code should be 200

  Scenario: A holder of iam:grant:iam cannot grant a reserved key it does not hold itself over REST or GraphQL and the attempt is audited
    Given a caller authenticated as an administrator that holds iam:grant:iam but not iam:upstream:credentials
    And an assignable role "Credentials grantor"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:upstream:credentials"]}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the response body should contain "The caller lacks the permission this operation needs."
    When the GraphQL operation is sent:
      """
      mutation { setRolePermissions(input: {id: "{role}", expectedVersion: 1, keys: ["iam:upstream:credentials"]}) { id } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the audit log should hold 1 escalation-denied "role.permissions.set" record within one second
    And the audit log should hold 0 committed "role.permissions.set" records
    And the outbox should hold 0 "iam.role_permissions.changed" events
    Given the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:route:anonymous"]}
      """
    Then the response status code should be 200
    And the outbox should hold 1 "iam.role_permissions.changed" event

  Scenario: A holder of iam:grant:iam cannot assign or strip a role that grants a reserved key it does not hold, and the full administrator can
    Given a caller authenticated as the bootstrapped administrator
    And an assignable role "Credentials operator"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/upstreams", "iam:route:core", "iam:upstream:credentials"]}
      """
    Then the response status code should be 200
    Given a caller authenticated as an administrator that holds iam:grant:iam but not iam:upstream:credentials
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    And the audit log should hold 1 escalation-denied "user_role.assign" record within one second
    And the outbox should hold 0 "iam.user_role.assigned" events
    Given the If-Match header '"2"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["rest:iam:POST /api/upstreams", "iam:route:core"]}
      """
    Then the response status code should be 403
    And the audit log should hold 1 escalation-denied "role.permissions.set" record within one second
    Given a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-ops"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    And the outbox should hold 1 "iam.user_role.assigned" event
    And the outbox should hold 1 "iam.privileged_role.assigned" event
