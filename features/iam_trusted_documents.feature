Feature: IAM trusted documents
  In order to let clients send only the hash of a GraphQL operation
  As an administrator
  I want to register, list and remove trusted documents over REST or GraphQL

  Scenario: Registering a trusted document over REST stores it once and audits its hash
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab" with body:
      """
      {"document": "query Me { me { id } }", "clientName": "web-app"}
      """
    Then the response status code should be 201
    And the JSON pointer "/hash" should equal "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    And the JSON pointer "/clientName" should equal "web-app"
    And the JSON pointer "/document" should equal "query Me { me { id } }"
    And the JSON pointer "/createdBy" should be present
    And the JSON pointer "/createdAt" should be present
    When PUT request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab" with body:
      """
      {"document": "query Me { me { id } }", "clientName": "web-app"}
      """
    Then the response status code should be 200
    And the JSON pointer "/hash" should equal "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    And the store should hold 1 trusted document
    And the audit log should hold 1 committed "trusted_document.register" record for the hash "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"

  Scenario: The GraphQL twins register, list and remove the same trusted documents
    Given a caller authenticated as the bootstrapped administrator
    When the GraphQL operation is sent:
      """
      mutation { registerTrustedDocument(input: {hash: "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9", clientName: "web-app", document: "query Other { me { name } }"}) { hash clientName document createdBy createdAt } }
      """
    Then the response status code should be 200
    And the GraphQL response should have no errors
    And the JSON pointer "/data/registerTrustedDocument/hash" should equal "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    And the JSON pointer "/data/registerTrustedDocument/clientName" should equal "web-app"
    When the GraphQL operation is sent:
      """
      query { trustedDocuments(first: 10) { items { hash clientName } nextCursor } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/trustedDocuments/items/0/hash" should equal "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    When GET request is sent to "/api/trusted-documents?limit=10"
    Then the response status code should be 200
    And the JSON pointer "/items/0/hash" should equal "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    When the GraphQL operation is sent:
      """
      mutation { removeTrustedDocument(input: {hash: "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"}) { hash } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/removeTrustedDocument/hash" should equal "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    And the store should hold 0 trusted documents
    And the audit log should hold 1 committed "trusted_document.register" record for the hash "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    And the audit log should hold 1 committed "trusted_document.remove" record for the hash "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"

  Scenario: Removing a trusted document over REST deletes it and an unknown hash is not found
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab" with body:
      """
      {"document": "query Me { me { id } }", "clientName": "web-app"}
      """
    Then the response status code should be 201
    When DELETE request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    Then the response status code should be 200
    And the JSON pointer "/hash" should equal "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    And the store should hold 0 trusted documents
    And the audit log should hold 1 committed "trusted_document.remove" record for the hash "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    When DELETE request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    Then the response status code should be 404

  Scenario: A document that is not executable is a validation failure that names the document
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/trusted-documents/480f1e359afa002773bf28d6a1a433a1b1c13fe32e00b16ac55bd7761de02670" with body:
      """
      {"document": "query Broken { me { id }", "clientName": "web-app"}
      """
    Then the response status code should be 422
    And the response body should contain "/problems/validation-failed"
    And the response body should contain "document"
    When the GraphQL operation is sent:
      """
      mutation { registerTrustedDocument(input: {hash: "480f1e359afa002773bf28d6a1a433a1b1c13fe32e00b16ac55bd7761de02670", clientName: "web-app", document: "query Broken { me { id }"}) { hash } }
      """
    Then the GraphQL error code should be "VALIDATION_FAILED"
    And the store should hold 0 trusted documents
    And the audit log should hold 0 committed "trusted_document.register" records for the hash "480f1e359afa002773bf28d6a1a433a1b1c13fe32e00b16ac55bd7761de02670"

  Scenario: A new document beyond 10,000 registered ones is a conflict
    Given a caller authenticated as the bootstrapped administrator
    And 10000 trusted documents are registered
    When PUT request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab" with body:
      """
      {"document": "query Me { me { id } }", "clientName": "web-app"}
      """
    Then the response status code should be 409
    And the response body should contain "/problems/trusted-document-limit"
    And the store should hold 10000 trusted documents

  Scenario: The read key lists trusted documents but cannot register or remove one over REST or GraphQL
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab" with body:
      """
      {"document": "query Me { me { id } }", "clientName": "web-app"}
      """
    Then the response status code should be 201
    Given an assignable role "Trusted document reader"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:trusted-document:read"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-docs-reader"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-docs-reader" through its assigned roles
    When GET request is sent to "/api/trusted-documents"
    Then the response status code should be 200
    And the JSON pointer "/items/0/hash" should equal "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    When the GraphQL operation is sent:
      """
      query { trustedDocuments { items { hash } } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/trustedDocuments/items/0/hash" should equal "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    When PUT request is sent to "/api/trusted-documents/28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9" with body:
      """
      {"document": "query Other { me { name } }", "clientName": "web-app"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When DELETE request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When the GraphQL operation is sent:
      """
      mutation { registerTrustedDocument(input: {hash: "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9", clientName: "web-app", document: "query Other { me { name } }"}) { hash } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    When the GraphQL operation is sent:
      """
      mutation { removeTrustedDocument(input: {hash: "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"}) { hash } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    And the store should hold 1 trusted document
    And the audit log should hold 1 committed "trusted_document.register" record for the hash "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    And the audit log should hold 0 committed "trusted_document.register" records for the hash "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    And the audit log should hold 0 committed "trusted_document.remove" records for the hash "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"

  Scenario: A caller without either key gets no trusted document operation, and no token is unauthenticated
    Given a caller authenticated as the bootstrapped administrator
    When PUT request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab" with body:
      """
      {"document": "query Me { me { id } }", "clientName": "web-app"}
      """
    Then the response status code should be 201
    Given an assignable role "Trusted document outsider"
    And the If-Match header '"1"'
    When PUT request is sent to "/api/roles/{role}/permissions" with body:
      """
      {"keys": ["iam:audit:read"]}
      """
    Then the response status code should be 200
    When POST request is sent to "/api/user-roles" with body:
      """
      {"subject": {"kind": "service", "id": "qa-docs-outsider"}, "roleId": "{role}", "scope": {"kind": "global"}}
      """
    Then the response status code should be 201
    Given a caller authenticated as the service "qa-docs-outsider" through its assigned roles
    When GET request is sent to "/api/trusted-documents"
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When PUT request is sent to "/api/trusted-documents/28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9" with body:
      """
      {"document": "query Other { me { name } }", "clientName": "web-app"}
      """
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When DELETE request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    Then the response status code should be 403
    And the response header "content-type" should contain "application/problem+json"
    When the GraphQL operation is sent:
      """
      query { trustedDocuments { items { hash } } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    When the GraphQL operation is sent:
      """
      mutation { registerTrustedDocument(input: {hash: "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9", clientName: "web-app", document: "query Other { me { name } }"}) { hash } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    When the GraphQL operation is sent:
      """
      mutation { removeTrustedDocument(input: {hash: "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"}) { hash } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    And the JSON pointer "/data" should be null
    Given a caller presenting a token signed by an unknown key
    When GET request is sent to "/api/trusted-documents"
    Then the response status code should be 401
    When PUT request is sent to "/api/trusted-documents/28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9" with body:
      """
      {"document": "query Other { me { name } }", "clientName": "web-app"}
      """
    Then the response status code should be 401
    When DELETE request is sent to "/api/trusted-documents/2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
    Then the response status code should be 401
    And the store should hold 1 trusted document
    And the audit log should hold 0 committed "trusted_document.register" records for the hash "28c88b43e97dbecc8993a55a145d977ab71732aa5b8b3e84cd17a3b100d0f9d9"
    And the audit log should hold 0 committed "trusted_document.remove" records for the hash "2e3e49f19828396c35f7f9415f5558239d37f5d85b674851f58bf43337f5aaab"
