# Architecture decision records

These records explain why the structure of the template is what it is. Each one has the same parts: the context that forced a decision, the decision, and its consequences. Each names the planning decisions it summarises, so a reader can trace a record back to the planning bundle (`AD-nn` are the core architecture decisions, `DD-nn` the delivery decisions). The [architecture overview](../architecture.md) shows how the decisions fit together.

| Record | Title | Planning decisions |
| --- | --- | --- |
| [0001](0001-workspace-and-layers.md) | Workspace and layers | AD-01, AD-02 |
| [0002](0002-architecture-gate.md) | Architecture gate | AD-03, AD-25 |
| [0003](0003-error-model.md) | Error model | AD-06 |
| [0004](0004-configuration.md) | Configuration | AD-07 |
| [0005](0005-persistence-and-migrations.md) | Persistence and migrations | AD-08, AD-20 |
| [0006](0006-health-and-liveness.md) | Health and liveness | AD-11, AD-12 |
| [0007](0007-api-contracts.md) | API contracts | AD-16, AD-17, AD-18, AD-19, DD-10 |
| [0008](0008-tests-coverage-mutation.md) | Tests, coverage and mutation | AD-23, AD-24, DD-09 |
| [0009](0009-make-execution-model.md) | Make execution model | DD-01, DD-02 |
| [0010](0010-workflow-layout.md) | Workflow layout | DD-08, DD-13 |
| [0011](0011-release-flow.md) | Release flow | DD-11, DD-12 |
| [0012](0012-container-images.md) | Container images | DD-19, DD-20 |
| [0013](0013-iam-bounded-context.md) | IAM bounded context `authorization/iam`, with the gateway as modules inside it | IAM architecture section 3, research section 2.5 (owner item D19) |
| [0014](0014-postgresql-and-replicated-policy-snapshot.md) | PostgreSQL as system of record and an in-process replicated policy snapshot instead of DynamoDB and DAX | IAM architecture section 13, research section 5 |
| [0015](0015-iam-is-the-api-gateway-split-planes-one-image-two-run-modes.md) | IAM is the API gateway: split planes, one image, two run modes | IAM architecture sections 3 and 20, FR-45, FR-54, FR-55, FR-67, NFR-31 |
| [0016](0016-token-validation-without-persistence-or-liveness-calls.md) | Token validation at the gateway without token persistence or liveness calls | IAM architecture sections 4.2, 7 and 16.1, FR-15, FR-55, NFR-6, NFR-20 |
| [0017](0017-policy-state-topic-transactional-outbox-and-fenced-relay.md) | Policy state topic, transactional outbox and fenced Kafka relay | IAM architecture sections 6.1, 9.1 to 9.3 and 15.1, FR-2, FR-46, FR-47, FR-70 |
| [0018](0018-permission-catalogue-generated-from-specifications.md) | Permission catalogue generated from OpenAPI and GraphQL specifications | IAM architecture section on the catalogue, FR-1, FR-2, FR-32, FR-36, FR-38 |
| [0019](0019-security-audit-log-and-access-decision-log.md) | Security audit log in PostgreSQL and access-decision log in Loki | IAM architecture sections 12 to 13, FR-49, FR-50, FR-52, NFR-24 |
| [0020](0020-effective-permissions-composed-at-check-time.md) | Effective permissions composed at check time | IAM architecture section 6, FR-1, FR-39, NFR-16 |
| [0021](0021-rest-and-graphql-parity.md) | REST and GraphQL parity for IAM operations | IAM architecture sections 5.5 and 8, FR-1, FR-19, NFR-7 |
| [0022](0022-security-controls-of-iam-and-the-gateway-edge.md) | Security controls of IAM and the gateway edge, with the OWASP API Top 10, IAM-specific and edge risks mapped to requirements and tests | IAM architecture sections 16.1 to 16.10, FR-3, FR-4, FR-5, FR-25, FR-67, FR-68, NFR-22, NFR-40 |
| [0023](0023-allow-list-additions-for-the-gateway.md) | Allow-list additions for the gateway | IAM architecture section 3.1, NFR-6 |
| [0024](0024-freshness-contract.md) | Freshness contract: watermark proof, replica-quorum epoch check, `T_hard` and Sync-Fence (proposed) | IAM architecture sections 9.5 to 9.8, FR-73, NFR-36 |
| [0025](0025-kafka-scope-and-inbound-user-service-events.md) | Kafka scope (amended) and inbound User service events | IAM architecture sections 10.2 and 15.3, FR-18, NFR-19 |
| [0026](0026-krafka-as-the-kafka-client.md) | krafka as the Kafka client: phase-0 spike results and rdkafka fallback | IAM architecture section 20.4, NFR-30 |
| [0027](0027-rate-limiting-with-valkey-and-its-degradation.md) | Rate limiting with Valkey and its degradation: GCRA script, store timeout, breaker and conservative local limit | IAM architecture section on rate limiting, FR-63, FR-65, NFR-42 |
| [0028](0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md) | Kubernetes on EKS: NLB with TLS in the pod, probes, AZ-aware readiness, zone-aware routing | IAM architecture sections 17.1 to 17.10, FR-88, NFR-39 |
| [0029](0029-kafka-on-strimzi-and-the-configuration-gates.md) | Kafka on Strimzi and the configuration gates | IAM architecture sections 9.1, 17.11 and 17.12, FR-53, FR-72, FR-88, NFR-25 |
| [0030](0030-streams-through-the-gateway-websocket-sse-and-graphql-subscriptions.md) | Streams through the gateway: WebSocket, SSE and GraphQL subscriptions | IAM architecture sections 8.5 and 8.6, FR-61, FR-62 |
| [0031](0031-first-release-sizing-and-deferred-large-fleet-mechanisms.md) | First-release sizing for 1,000 rps and deferred large-fleet mechanisms (estimates until Stories 16.7 and 16.8 run) | IAM architecture sections 17.3, 17.4, 17.7, 20.2 and 20.6, NFR-33, NFR-34, NFR-38, NFR-39 |
| [0032](0032-forwarding-client-credentials-needs-its-own-grant-key.md) | Forwarding client credentials needs its own grant key: `iam:upstream:credentials` | IAM requirements FR-4, FR-56, FR-68, owner decision of 2026-11-29 |
| [0033](0033-merged-openapi-document-served-by-the-gateway.md) | Merged OpenAPI document served by the gateway: one document per docs host, composed from the policy snapshot | Issue #27 research section 5, FR-1 to FR-6, NFR-6, NFR-11 |
| [0034](0034-federation-router-composition-and-authorization-of-federated-requests.md) | Federation router, composition and authorization of federated requests: Hive Router as a loopback sidecar, composition in IAM, front-door authorization and the fast path | Issue #27 research sections 3, 4 and 10 to 12, owner decisions A to D of 2026-12-04, FR-8 to FR-10, FR-14, FR-19, FR-22 to FR-33, NFR-12, NFR-15 to NFR-19 |
| [0035](0035-one-zone-sizing-behind-the-shared-edge.md) | One-zone sizing of the gateway behind the shared edge, with the measurement plan (proposed) | Kubernetes stories 16.2, 16.3, 16.5, 16.10 and 16.17; amends 0028, 0029 and 0031 |
| [0036](0036-kubernetes-service-account-tokens-for-automated-callers.md) | Kubernetes service-account tokens for automated callers of IAM, checked through TokenReview (proposed) | Kubernetes story 16.7, FR-3, FR-25 |
| [0037](0037-single-broker-kafka-gate-level.md) | A Kafka gate level for a platform with one broker: `single-broker` (proposed) | Kubernetes story 16.1, FR-72; amends 0029 |
| [0038](0038-victorialogs-as-the-access-log-store.md) | VictoriaLogs as a store of the access log, filled by the log collector | Kubernetes story 16.4, FR-50, FR-52, NFR-24; amends 0019 |
| [0039](0039-verification-of-a-deployed-release.md) | Verification of a deployed release: lanes, guards and read-only checks (proposed) | Kubernetes stories 16.14 and 16.18 |
| [0040](0040-plain-http-behind-the-platform-edge.md) | Plain HTTP behind the platform edge: `GATEWAY_PLAIN_HTTP` | Kubernetes stories 16.3 and 16.5; amends 0028 |
| [0041](0041-secrets-through-the-kubernetes-api.md) | Secrets in a namespace of their own, read through the Kubernetes API | Kubernetes epic 16, owner decision of 2026-12-26; amends 0040 |
| [0042](0042-test-traffic-in-the-gateway.md) | Test traffic in the gateway: tokens by digest, the new version of a service and the writes of the QA agents (proposed) | Platform stories S37.5, S37.8 and S37.17 |
| [0043](0043-safe-logging.md) | Safe logs that explain a failure: one format, a scrubber, the network of a client and the checks in CI | owner decision of 2026-12-28; amends 0038 |

A downstream service keeps its own records in this directory next to the twelve of the template, the twenty of the IAM gateway (0013 to 0032), those of the gateway's cross-service features (0033 and 0034) and those of its Kubernetes platform (0035 onwards). To add one, copy the form of an existing record, number it with the next free four-digit prefix and add a row to the table above.
