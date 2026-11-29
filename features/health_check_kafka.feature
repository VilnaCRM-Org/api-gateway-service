Feature: Kafka health check
  In order to know that the gateway can follow the state topic
  As an administrator
  I want the health endpoint to report an unavailable Kafka

  Scenario: Checking the health when Kafka is unavailable
    Given Kafka is not available
    When GET request is sent to "/api/health"
    Then the response status code should be 500
    And the response body should contain "Kafka is not available"
