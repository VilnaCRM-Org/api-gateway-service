# PRD: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `create-prd`. Inputs: issue #27, `product-brief.md`, `research.md`.

## Executive Summary

The gateway gains two cross-service capabilities. First, it serves one OpenAPI 3.1 document per public host at `GET /api/docs/openapi.json` (viewer at `GET /api/docs`), composed from the active OpenAPI specifications IAM stores, with the gateway's own route table applied; the document follows every activation, retirement and route change because it is derived from the replicated policy snapshot. Second, it serves one federated GraphQL endpoint `POST /graphql`: IAM composes a Federation v2 supergraph from the registered subgraph SDLs at activation (refusing a non-composing SDL with 422), publishes it through the policy state, and an existing router (Hive Gateway, MIT) executes cross-service queries behind the gateway. The gateway keeps authentication, revocation, rate limiting and request limits in front of the router and authorizes every selected field against the supergraph with the key of its owning subgraph, all or nothing. ADRs 0033 and 0034 record the decisions; the local compose stack proves the flow with IAM's own subgraph and a stub subgraph.

## Functional Requirements

| Id | Requirement | Observable through | Issue criterion |
| --- | --- | --- | --- |
| FR-1 | On a host listed in `GATEWAY_DOCS_HOSTS`, `GET /api/docs/openapi.json` on the public gateway listener returns 200 `application/json` with an OpenAPI 3.1 document whose `paths` hold every operation of every service whose active OpenAPI specification is covered by a route of that service on that host, as the gateway exposes it, and whose `tags` name each such service. | REST, e2e `iam_gateway_docs.feature` | 1 |
| FR-2 | After `POST /api/openapi-specs/{id}/retirement` retires a service's only active version, the next `GET /api/docs/openapi.json` returns 200 and its `paths` no longer hold that service's operations; after a new activation they appear without a gateway restart. | REST, e2e | 2 |
| FR-3 | The merged document resolves name clashes and unifies the document: every component is renamed `{service}.{Name}` with every internal `$ref` rewritten; `servers` is `https://{host}`; one `bearerAuth` security scheme; operations behind anonymous routes carry `security: []`; each operation carries only its service's tag; 3.0 `nullable` and boolean exclusive bounds are normalised to 3.1. | unit tests, e2e | 1 |
| FR-4 | The merged document is served with a strong `ETag`, `Cache-Control: no-cache`, answers `If-None-Match` with 304, and answers `HEAD`; a document above 32 MiB is not served (503 `docs_unavailable`). | REST, integration | 1 |
| FR-5 | `GET /api/docs` on a docs host returns 200 `text/html` with a viewer that loads `/api/docs/openapi.json`; its static assets are served under `/api/docs/{*file}`; on hosts not listed in `GATEWAY_DOCS_HOSTS` these paths keep routing to upstreams. | REST, e2e | 1 |
| FR-6 | IAM publishes, per service, the document of the most recently activated active OpenAPI version in the policy state, in the same transaction as the activation or retirement, as content-addressed chunks; gateways rebuild their snapshot from it. | integration (state rows, snapshot) | 1, 2 |
| FR-7 | Administrators register a service as a subgraph with `PUT /api/subgraphs/{service}` (`routingUrl`), list registrations with `GET /api/subgraphs` and remove one with `DELETE /api/subgraphs/{service}`, with equal answers through GraphQL (`registerSubgraph`, `subgraphs`, `removeSubgraph`), audited, behind IAM grant keys. | REST, GraphQL, e2e | 3, 7 |
| FR-8 | When a registered service's GraphQL version is activated (`POST /api/graphql-specs/{id}/permissions`) or retired, or a registration changes, IAM composes the supergraph from every registered service's latest active Federation v2 SDL in the same transaction; a composition error answers 422 `application/problem+json` `/problems/supergraph-composition-failed` whose `errors` name each rule, subgraph and coordinate, and the stored supergraph, catalogue and policy version are unchanged. | REST, e2e | 7 |
| FR-9 | Composition supports `@link` (federation v2.x), `@key` (including `resolvable: false`), `@shareable` and `@external` on key fields; any other federation directive is a composition error; the output is a deterministic supergraph SDL (`link` v1.0, `join` v0.3). | unit tests, golden fixtures | 3, 7 |
| FR-10 | IAM publishes the composed supergraph in the policy state; each gateway serves its snapshot's supergraph at `GET /internal/supergraph.graphql` on the internal listener with an `ETag` equal to its hash, 503 while none exists. | integration | 3 |
| FR-11 | Given a valid token with the needed keys and two active subgraphs, `POST /graphql` on the public listener with one query selecting a field of each subgraph, one resolved through an entity reference, returns 200 with both fields in `data` and no `errors` entry. | e2e `iam_gateway_federation.feature` | 3 |
| FR-12 | `POST /graphql` without an `Authorization` header returns 401 `application/problem+json` and no subgraph is called. | e2e (stub call counter) | 4 |
| FR-13 | `POST /graphql` with a token whose session was revoked returns 401 `application/problem+json`. | e2e | 5 |
| FR-14 | A federated operation is authorized against the supergraph: every selected coordinate needs `gql:{owner}:{Type}.{field}` of every owning subgraph; IAM-owned root fields are decided by the IAM access guard; introspection needs every subgraph's `__introspection` key; a deny returns 403 `application/problem+json` `/problems/permission_missing` for the whole request, no subgraph is called and no data is returned. | unit, integration, e2e | 6 |
| FR-15 | Rate limits, the parse budget, the body limit and the document limits apply to federated routes exactly as to GraphQL routes (429, 413, 400, 403), and a stale snapshot answers 503 `iam_stale`. | integration | 3, 4 |
| FR-16 | A route may carry the flag `federated` (requires `graphql`, service `federation`); `federation` is a reserved catalogue service (uploads 403); the route API, its GraphQL twin and the contract snapshots carry the flag. | REST, GraphQL, contract snapshots | 3 |
| FR-17 | IAM's GraphQL schema is a Federation v2 subgraph: `Role` is an entity keyed by `id` whose reference resolver applies the same use case and access rule as `Query.role`; the SDL IAM registers for itself is the Federation v2 export; `_entities` and `_service` stay denied through the iam host's GraphQL route. | GraphQL, e2e | 3 |
| FR-18 | The compose stack runs a stub subgraph (`federation-stub`) with an entity `Project` that references `Role`, and the router (`federation-router`), reachable only from the gateway; the gateway route `POST /graphql` reaches the router. | e2e, compose | 3 |
| FR-19 | ADR 0033 (merged OpenAPI document) and ADR 0034 (router choice, composition, delivery, authorization of federated requests) are recorded and indexed. | `make.docs_check` | tasks 1, 2 |
| FR-20 | Documentation for service teams states what Core, User and Notification must expose (an OpenAPI 3.1 JSON document whose paths equal the gateway routes; a Federation v2 subgraph SDL within the supported subset served at a routing URL) and how they register it; operator documentation covers the settings, the router, the supergraph endpoint and the failure modes. | `make.docs_check` | task 11 |
| FR-21 | `GET /ping` returns 200 while the change is deployed (control plane and gateway probe listener). | e2e, compose health | 8 |

## Non-Functional Requirements

| Id | Requirement | Gate |
| --- | --- | --- |
| NFR-1 | Line and function coverage stay at 100 % for every changed crate. | `make.tests_with_coverage` |
| NFR-2 | Zero surviving mutants in the changed code; each story aims at about 20 new mutants or fewer. | `make.mutation_tests_diff` |
| NFR-3 | Zero clippy findings; no `#[allow]`; an `#[expect]` only with a reason where the lint policy permits it. | `make.lint_code`, `make.static_analysis` |
| NFR-4 | Zero architecture violations; no new external crate in a layer; no change to a file listed in `protected-config.toml` without the `approved-config-change` label. | `make.architecture`, `make.validate_configuration` |
| NFR-5 | Zero complexity violations. | `make.complexity` |
| NFR-6 | Freshness and revocation keep ADR 0016 and ADR 0024: one snapshot per request, decisions only from the snapshot, fail closed (503 `iam_stale`) on the docs endpoints and federated routes; no database read on the request path. | integration, e2e |
| NFR-7 | The router and subgraphs are reachable only from the gateway (no published router port on the public interface); `Authorization` is forwarded only to the router upstream marked `forwardCredentials`. | compose review, e2e |
| NFR-8 | The router image is pinned by version tag and digest and scans with zero HIGH/CRITICAL findings; the service image keeps zero. | `make.image_scan`, `make.validate_invariants` |
| NFR-9 | Contract snapshots are regenerated in the story that changes a contract; OpenAPI and GraphQL diffs report no unapproved breaking change. | `make.validate_contract_snapshots`, `make.openapi_diff`, `make.graphql_diff` |
| NFR-10 | Smoke load budgets: federated query p99 ≤ 150 ms at 20 rps, merged document p99 ≤ 50 ms; existing budgets unchanged; budgets only tighten afterwards. | `make.smoke_load_tests` |
| NFR-11 | Size bounds: a supergraph above 8 MiB is a composition error; a merged document above 32 MiB is not served; state chunks stay at 1 MiB or less. | unit, integration |
| NFR-12 | The router's licence is OSI-approved permissive (MIT), recorded in ADR 0034; an ELv2 fallback needs a recorded owner decision. | ADR review |
| NFR-13 | Documentation and environment tables match the code (every new setting and compose variable documented, no extra row). | `make.docs_check` |
| NFR-14 | The architecture model lists the router container and its relationships. | `make.validate_architecture_model` |

## Product Scope

In scope: FR-1 to FR-21 and NFR-1 to NFR-14 inside this repository: the `authorization/iam` context (domain, application, infrastructure), the composition root `crates/service`, migrations, contract snapshots, compose stack, CI workflows, load tests, ADRs and docs.

Out of scope: changes in the Core, User and Notification repositories; query planning in Rust; connector mappings for REST-only services; federation directives outside the subset of FR-9; a schema registry; per-field partial responses for denied fields (the whole-request 403 is the decision); production Kubernetes manifests of the router beyond the documented contract.

> Assumption: the whole-request 403 form satisfies issue criterion 6 ("or 403 for the whole request, as the ADR decides").

> Assumption: one merged document per docs host, because route keys are unique per host and the same path exists on several hosts.
