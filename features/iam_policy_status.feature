Feature: IAM policy status and propagation wait
  In order to tell where a policy change is stuck and to confirm when it is in force
  As an operator
  I want to read how far each policy version travelled and to wait for a version over REST or GraphQL

  Scenario: The status is read over REST and over GraphQL with one entry per gateway pod
    Given a caller authenticated as the bootstrapped administrator
    And the Prefer header "wait=propagated"
    When POST request is sent to "/api/roles" with body:
      """
      {"name": "Status reader"}
      """
    Then the response status code should be 201
    When GET request is sent to "/api/policy-status"
    Then the response status code should be 200
    And the JSON pointer "/committedVersion" should equal the committed policy version
    And the JSON pointer "/publishedVersion" should equal the committed policy version
    And the JSON pointer "/publishedOffset" should be present
    And the JSON pointer "/logEpoch" should be present
    And the JSON pointer "/outboxAgeMs" should be present
    And the JSON pointer "/userEventsConsumerLagMs" should equal the number 0
    And the JSON array at "/pods" should have 2 items
    And the JSON pointer "/pods/0/name" should equal "gateway-1"
    And the JSON pointer "/pods/0/appliedVersion" should be present
    And the JSON pointer "/pods/0/proofAgeMs" should equal the number 120
    And the JSON pointer "/pods/1/name" should equal "gateway-2"
    And the JSON pointer "/pods/1/appliedVersion" should be present
    And the JSON pointer "/pods/1/proofAgeMs" should equal the number 120
    When the GraphQL operation is sent:
      """
      { policyStatus { committedVersion publishedVersion publishedOffset logEpoch outboxAgeMs userEventsConsumerLagMs pods { name appliedVersion proofAgeMs } } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/policyStatus/committedVersion" should equal the committed policy version
    And the JSON pointer "/data/policyStatus/publishedVersion" should equal the committed policy version
    And the JSON pointer "/data/policyStatus/publishedOffset" should be present
    And the JSON pointer "/data/policyStatus/logEpoch" should be present
    And the JSON pointer "/data/policyStatus/outboxAgeMs" should be present
    And the JSON pointer "/data/policyStatus/userEventsConsumerLagMs" should equal the number 0
    And the JSON array at "/data/policyStatus/pods" should have 2 items
    And the JSON pointer "/data/policyStatus/pods/0/name" should equal "gateway-1"
    And the JSON pointer "/data/policyStatus/pods/0/appliedVersion" should be present
    And the JSON pointer "/data/policyStatus/pods/0/proofAgeMs" should equal the number 120
    And the JSON pointer "/data/policyStatus/pods/1/name" should equal "gateway-2"
    And the JSON pointer "/data/policyStatus/pods/1/appliedVersion" should be present
    And the JSON pointer "/data/policyStatus/pods/1/proofAgeMs" should equal the number 120

  Scenario: With the relay stopped the committed version stays above the published one and the outbox age grows
    Given the outbox relay is stopped
    And a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/session-revocations" with body:
      """
      {"userId": "0190f2a8-7b3c-7d4e-8f10-1234567890ab", "sessionIds": ["e2e-stuck-1"]}
      """
    Then the response status code should be 202
    When 2 seconds pass
    And GET request is sent to "/api/policy-status"
    Then the response status code should be 200
    And the JSON pointer "/committedVersion" should equal the committed policy version
    And the JSON pointer "/committedVersion" should be at least the number 1
    And the JSON pointer "/publishedVersion" should be null
    And the JSON pointer "/publishedOffset" should be null
    And the JSON pointer "/outboxAgeMs" should be at least the number 2000
    When the GraphQL operation is sent:
      """
      { policyStatus { committedVersion publishedVersion outboxAgeMs } }
      """
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/policyStatus/committedVersion" should equal the committed policy version
    And the JSON pointer "/data/policyStatus/publishedVersion" should be null
    And the JSON pointer "/data/policyStatus/outboxAgeMs" should be at least the number 2000

  Scenario: A published version is confirmed complete over REST and over GraphQL
    Given a caller authenticated as the bootstrapped administrator
    And the Prefer header "wait=propagated"
    When POST request is sent to "/api/roles" with body:
      """
      {"name": "Propagation waiter"}
      """
    Then the response status code should be 201
    When the propagation of the committed policy version is requested over REST
    Then the response status code should be 200
    And the JSON pointer "/policyVersion" should equal the committed policy version
    And the JSON pointer "/status" should equal "complete"
    And the JSON pointer "/podsAcknowledged" should equal the number 2
    And the JSON pointer "/podsTimedOut" should equal the number 0
    When the propagation of the committed policy version is requested over GraphQL
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/policyVersionPropagation/policyVersion" should equal the committed policy version
    And the JSON pointer "/data/policyVersionPropagation/status" should equal "COMPLETE"
    And the JSON pointer "/data/policyVersionPropagation/podsAcknowledged" should equal the number 2
    And the JSON pointer "/data/policyVersionPropagation/podsTimedOut" should equal the number 0

  Scenario: With one gateway pod not answering the wait is bounded over REST and over GraphQL
    Given the second gateway pod does not answer
    And a caller authenticated as the bootstrapped administrator
    When POST request is sent to "/api/roles" with body:
      """
      {"name": "Waiting for a paused pod"}
      """
    Then the response status code should be 201
    When the propagation of the committed policy version is requested over REST
    Then the response status code should be 200
    And the JSON pointer "/status" should equal "bounded"
    And the JSON pointer "/podsAcknowledged" should equal the number 1
    And the JSON pointer "/podsTimedOut" should equal the number 1
    When the propagation of the committed policy version is requested over GraphQL
    Then the GraphQL response should have no errors
    And the JSON pointer "/data/policyVersionPropagation/status" should equal "BOUNDED"
    And the JSON pointer "/data/policyVersionPropagation/podsAcknowledged" should equal the number 1
    And the JSON pointer "/data/policyVersionPropagation/podsTimedOut" should equal the number 1

  Scenario: A version that is not published yet is refused over REST and over GraphQL
    Given a caller authenticated as the bootstrapped administrator
    When the propagation of the policy version 999999 is requested over REST
    Then the response status code should be 422
    And the JSON pointer "/violations/0/propertyPath" should equal "version"
    When the propagation of the policy version 999999 is requested over GraphQL
    Then the GraphQL error code should be "VALIDATION_FAILED"

  Scenario: A subject without the catalogue keys of the operations is refused over REST and over GraphQL
    Given a caller authenticated with a valid service token that holds no IAM key
    When GET request is sent to "/api/policy-status"
    Then the response status code should be 403
    When GET request is sent to "/api/policy-versions/1/propagation"
    Then the response status code should be 403
    When the GraphQL operation is sent:
      """
      { policyStatus { committedVersion } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
    When the GraphQL operation is sent:
      """
      { policyVersionPropagation(policyVersion: 1) { status } }
      """
    Then the GraphQL error code should be "FORBIDDEN"
