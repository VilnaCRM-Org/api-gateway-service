@gateway
Feature: Merged OpenAPI document of the docs hosts
  In order to read the REST API of every service behind the gateway in one place
  As a frontend developer
  I want a docs host of the public listener to serve one OpenAPI document merged from the active specifications of the services it routes

  Scenario: The running service answers its liveness probe
    When GET request is sent to "/ping"
    Then the response status code should be 200
    And the response body should contain "pong"

  Rule: Two services with active OpenAPI specifications are routed on a docs host

    Background:
      Given a caller authenticated as the bootstrapped administrator
      And an upstream exists with name "billing" of the catalogue service "billing"
      When POST request is sent to "/api/routes" for the upstream "billing" with body:
        """
        {"host": "docs.example.test", "methods": ["GET"], "pathPattern": "/api/invoices", "service": "billing", "upstreamId": "UPSTREAM"}
        """
      Then the response status code should be 201
      When POST request is sent to "/api/openapi-specs" with body:
        """
        {"service": "billing", "document": "{\"openapi\":\"3.1.0\",\"info\":{\"title\":\"Billing\",\"version\":\"1\"},\"paths\":{\"/api/invoices\":{\"get\":{\"operationId\":\"listInvoices\",\"responses\":{\"200\":{\"description\":\"The invoices.\"}}}}}}"}
        """
      Then the response status code should be 201
      When POST request is sent to "/api/openapi-specs/{id}/permissions" with body:
        """
        {}
        """
      Then the response status code should be 201
      Given an upstream exists with name "shipping" of the catalogue service "shipping"
      When POST request is sent to "/api/routes" for the upstream "shipping" with body:
        """
        {"host": "docs.example.test", "methods": ["GET"], "pathPattern": "/api/parcels", "service": "shipping", "upstreamId": "UPSTREAM"}
        """
      Then the response status code should be 201
      When POST request is sent to "/api/openapi-specs" with body:
        """
        {"service": "shipping", "document": "{\"openapi\":\"3.1.0\",\"info\":{\"title\":\"Shipping\",\"version\":\"1\"},\"paths\":{\"/api/parcels\":{\"get\":{\"operationId\":\"listParcels\",\"responses\":{\"200\":{\"description\":\"The parcels.\"}}}}}}"}
        """
      Then the response status code should be 201
      When POST request is sent to "/api/openapi-specs/{id}/permissions" with body:
        """
        {}
        """
      Then the response status code should be 201

    Scenario: A docs host serves one OpenAPI 3.1 document with the operations and the tags of both services
      When GET request is sent to "/api/docs/openapi.json" of the docs host "docs.example.test" through the gateway built from the state rows
      Then the response status code should be 200
      And the response header "content-type" should contain "application/json"
      And the JSON pointer "/openapi" should equal "3.1.0"
      And the JSON pointer "/paths/~1api~1invoices/get" should be present
      And the JSON pointer "/paths/~1api~1parcels/get" should be present
      And the tags of the merged OpenAPI document should name exactly the services "billing, shipping"

    Scenario: The operations of a retired specification leave the next merged document
      When GET request is sent to "/api/docs/openapi.json" of the docs host "docs.example.test" through the gateway built from the state rows
      Then the response status code should be 200
      And the JSON pointer "/paths/~1api~1parcels/get" should be present
      When POST request is sent to "/api/openapi-specs/{id}/retirement" with body:
        """
        {}
        """
      Then the response status code should be 200
      And the JSON pointer "/status" should equal "retired"
      When GET request is sent to "/api/docs/openapi.json" of the docs host "docs.example.test" through the gateway built from the state rows
      Then the response status code should be 200
      And the response header "content-type" should contain "application/json"
      And the JSON pointer "/openapi" should equal "3.1.0"
      And the JSON pointer "/paths/~1api~1invoices/get" should be present
      And the JSON pointer "/paths/~1api~1parcels" should be absent
      And the tags of the merged OpenAPI document should name exactly the services "billing"
