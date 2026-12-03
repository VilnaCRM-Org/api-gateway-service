# Research: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `technical-research` (bmalph stages this file as `technical-research.md`). Plan iteration 1/5. Every finding below was read from the repository on branch `feat/27-serve-one-merged-openapi-document-and-a` (main after PR #25) unless it is marked UNVERIFIED. Statements about third-party products come from prior knowledge and were not re-checked against their current upstream documentation in this session; each such statement is marked UNVERIFIED and Story 1.1 (spike) verifies it before any other federation story starts.

## 1. Current state of the touched contexts

### 1.1 Workspace and layers

- Toolchain 1.99.1 (`rust-toolchain.toml`), edition 2024 (`Cargo.toml:24`).
- Live `[workspace].members`: `crates/authorization/iam/{domain,application,infrastructure}`, `crates/company-subdomain/some-module/*`, `crates/internal/health-check/*`, `crates/service`, `crates/shared/*`, `tests/e2e`, `tests/support`, `xtask`. The profile list `architecture.bounded_contexts` (`company-subdomain/some-module`, `internal/health-check`) omits `authorization/iam`; the live members win (drift recorded in `run-summary.md`).
- Every component of this change fits the existing bounded context `authorization/iam` (spec storage, catalogue, gateway snapshot, gateway authorizer) and the composition root `crates/service` (gateway listeners and the pipeline). No new bounded context and no new crate is needed, so the story-1 scaffold rule does not apply.
- `architecture.toml` is protected. Allowed externals: domain `async-trait, thiserror, uuid`; application `async-graphql, async-trait, axum, futures-util, humantime, serde, thiserror, tokio, tracing, utoipa, utoipa-axum, uuid, validator` (`serde_json` is dev-only); infrastructure adds `arc-swap, matchit, moka, serde_json, sha2, sqlx, krafka, …` and forbids `async-graphql`, `axum`, `utoipa` transitively; `service` allows every crate. Consequence: JSON manipulation in the application layer must use `async_graphql::Value` read and written through `axum::Json`, exactly as `JsonOpenApiDocumentParser` already does (`crates/authorization/iam/application/src/http/openapi_document_parser.rs:3-4`); hashing (`sha2`) stays in infrastructure or `crates/service`; GraphQL parsing (`async-graphql`) stays in the application layer.

### 1.2 How IAM stores and activates specifications

- Tables (`migrations/20261122222859_*`, `migrations/20261122213957_*`): `iam_openapi_specs(id, service, content_hash, document, status draft|active|retired, uploaded_by, created_at, activated_at, retired_at)` and `iam_graphql_specs` (same shape, `sdl` column). Rows are immutable (trigger), unique on `(service, content_hash)`. Parsed operations and fields live in `iam_openapi_spec_operations`, `iam_graphql_spec_fields`, `iam_graphql_spec_possible_types`; the catalogue in `iam_rest_permissions` and `iam_graphql_permissions`.
- Aggregates `OpenApiSpec` and `GraphQlSpec` (`iam/domain/src/openapi_spec.rs`, `graphql_spec.rs`): `activate` (refused for a retired version), `retire`.
- Routes (`crates/service/src/openapi.rs:108-114`): `POST/GET /api/openapi-specs`, `GET /api/openapi-specs/{id}`, `GET …/{id}/diff`, `POST …/{id}/permissions` (activation, `rest_activation.rs:177-259`), `POST …/{id}/retirement` (`spec_retirement.rs:298-363`), mirrored for `/api/graphql-specs` (`graphql_spec.rs`, `graphql_activation.rs:186-268`, `spec_retirement.rs:227-293`). Uploads under the reserved service `iam` answer 403. Documents are limited to 6 MiB (413). OpenAPI documents are JSON only (3.0 and 3.1, internal `#/` references only).
- Activation answers 201 (200 for an already active version), 404, 409 (retired version, concurrent change, `/problems/flag-downgrade-confirmation-required`, `/problems/orphan-confirmation-required`), 422 `/problems/validation-failed` (renames, idempotency key). One activation is one transaction (`CreateRestPermissionsCommandHandler`, `create_rest_permissions.rs:66-120`; `unit_of_work.rs`): status, catalogue entries, grants, epoch, next policy version, outbox event rows and outbox state rows (`state_writer.rs`), audit, receipt and idempotency, guarded by the policy version it was decided against (ADR 0018).
- ADR 0018: keys exist only from activated versions; the catalogue is the union of the active versions; a key held by several versions takes the most restrictive flags.
- ADR 0021: one use case and two thin adapters (REST handler and GraphQL resolver); every error is a Problem first and maps to a GraphQL `extensions.code`; both contract snapshots are regenerated in the same story.

### 1.3 Permission keys

- `PermissionKey` (`iam/domain/src/value_object/permission_key.rs`): REST `rest:{service}:{METHOD} {template}` with normalised templates (`/projects/{}/members`); GraphQL `gql:{service}:{Type}.{field}` for every field of every object and interface type, plus `gql:{service}:__introspection` once a version is active.
- Derivation: `PermissionCatalogue::for_graphql` / `for_rest` (`iam/domain/src/policy/permission_catalogue.rs:35-85`); the SDL adapter `AsyncGraphQlSchemaParser` (`iam/application/src/graphql/schema_parser.rs`) uses `async_graphql::parser::parse_schema`. Flags come from `@iamSensitive` / `@iamAuditAlways` and `x-iam-sensitive`.

### 1.4 Routes, upstreams and path mapping

- `Upstream` (`iam/domain/src/upstream.rs`, table `iam_upstreams`): Kubernetes Service name, namespace, port, protocol, `forwardCredentials` (needs the grant key `iam:upstream:credentials`, ADR 0032), limits. Resolved as `{service}.{namespace}.svc.cluster.local`; in compose through `UPSTREAM_ENDPOINTS_HOST_FILE` (`config/upstream/dev-static-endpoints.json` maps an upstream name to `{address, port, zone, pod}`).
- `Route` (`iam/domain/src/route.rs`, table `iam_routes`): `host, methods[], path_pattern, service, upstream_id`, flags `graphql`, `streaming`, `anonymous`, enforcement mode, limits.
- The gateway forwards the canonical normalised path unchanged: there is no prefix stripping or rewrite (`pipeline.rs:548, 818-825`). So a path in a service's OpenAPI document equals the path the gateway exposes for that service; "host and route mapping applied" means selecting the operations a route of that service covers on a host and stating that host as the server.

### 1.5 The gateway pipeline and GraphQL authorization

- Public listener `GATEWAY_LISTEN` (:8443) is `Router::new().fallback(serve)` (`pipeline.rs:736`): it has no fixed routes; every request is matched by host, method and canonical path against the snapshot route table. Other listeners: east-west `GATEWAY_MESH_LISTEN` (:8444), internal `GATEWAY_INTERNAL_LISTEN` (:9090, `/internal/freshness`, `/internal/policy/applied`), decision `GATEWAY_DECISION_LISTEN` (:9091), probe `GATEWAY_PROBE_LISTEN` (:9092, `/ping`, readiness, `/metrics`).
- Stage order (`Pipeline::admit`, `pipeline.rs:468-510`): read-your-writes barrier (503 `iam_propagating`) → snapshot and freshness (503 `iam_stale`, fail closed) → method and path normalisation → CORS preflight → GraphQL POST-only → route match by host (404) → rate limits before authentication (per-IP guard, address and route policies, 429) → authentication and revocation from the same snapshot (`authenticate`, `SnapshotRevocationView`, 401; 503 when unavailable) → CSRF → subject rate limits → authorization (`RequestAuthorizer`) → assemble and forward (`HyperUpstreamForwarder`, body limit 413, 502/503/504).
- GraphQL route recognition is the route flag `graphql`, not a path. Envelope checks (`pipeline/graphql.rs`): POST, `application/json`, body limit, members `query/operationName/variables/extensions`, persisted queries refused, batch ≤ 10; failures → 400 `/problems/malformed_graphql_request`.
- Analysis: `GraphQlRequestAnalyzer` (`iam/application/src/gateway/graphql_request.rs`) with a document cache keyed by catalogue epoch and a per-subject parse budget (`GRAPHQL_PARSE_MISSES_PER_SECOND`, `GRAPHQL_PARSE_BYTES_PER_SECOND`); `AsyncGraphQlDocumentAnalyzer` with `DocumentLimits::decision_api()` (64 KiB, depth 15, 500 coordinates, 50 aliases, 100 fragments).
- Authorization (`request_authorizer/graphql.rs:82-165`): every selected field at every depth becomes `gql:{route.service}:{Type}.{field}`; the decision is all or nothing; a denial is 403 `application/problem+json` `/problems/permission_missing` (or `unknown_operation`, `unknown_service`), never GraphQL `errors[]`. IAM's own service decides root fields only through `IamAccessGuard`, which denies operations without a rule row.
- The type graph comes from the snapshot catalogue (`LoadedSnapshotReads::service_catalog`, `snapshot_reads.rs:100-180`: key, return type, possible types), cached per log epoch and version. The snapshot holds no SDL and no OpenAPI document.
- Identity forwarded upstream (`pipeline/headers.rs`): `X-IAM-Subject`, `X-IAM-Subject-Kind`, `X-IAM-Session`, `X-IAM-Policy-Version`, `X-Forwarded-For`, `X-Request-Id`; no signed assertion; incoming `x-iam-*`, forwarding and client-address headers are stripped; `Authorization` is removed unless the upstream has `forwardCredentials`.

### 1.6 Policy snapshot replication and freshness

- ADR 0014: PostgreSQL is the system of record; every gateway holds the whole policy in an in-process snapshot replicated from Kafka; no database read on the request path.
- ADR 0017: transactional outbox, gap-free policy version, fenced relay to the one-partition compacted `iam.policy.state.v1`; catalogues travel as content-addressed chunks of at most 1 MiB (`StateKey` `catalog/{svc}/manifest`, `catalog/{svc}/{ver}/{chunk}`, `iam/domain/src/state/key.rs`; `PolicyState`, `StateRecord`, `iam/domain/src/state/model.rs`).
- Gateway side: `PolicySnapshotBuilder`, `ArcSwapPolicySnapshot` (`iam/infrastructure/src/policy_snapshot/`), the single apply thread (`crates/service/src/bootstrap/gateway/apply_thread.rs`), `DerivedStateChecker` withdraws a mismatching snapshot (503).
- ADR 0016: offline RS256 verification, no token persistence, revocation as replicated state. ADR 0024: one snapshot per request, freshness proof within `T_hard` (`FRESHNESS_HARD_BOUND` 15 s), fail closed with 503 `iam_stale`. ADR 0027: Valkey GCRA limits with a conservative local fallback, never 503. ADR 0030: streams and subscriptions decided per operation, all or nothing.
- `specs/8-iam-scaffolding-and-spikes/research.md:412` records the assumption that the gateway "is not federated": every document resolves against exactly one service's catalogue. This issue supersedes that assumption for routes marked federated only; per-service GraphQL routes keep their behaviour.

### 1.7 IAM's own GraphQL and docs

- Schema: `crates/service/src/graphql/schema.rs` (`Schema::build(Query, Mutation, EmptySubscription)`, depth 20, complexity 2,000); `iam_sdl()` registers IAM's own SDL at startup (`register_own_specs`). No federation support is enabled anywhere; `async-graphql = 7.2.1` with `default-features = false, features = ["uuid"]`.
- The control plane serves `/api/docs` (Swagger UI from `utoipa-swagger-ui` 10, vendored), `/api/docs/openapi.json`, `/api/docs/{*file}` and `POST /api/graphql` on `APP_HOST:APP_PORT` (8081). Through the gateway they are reached on the iam host via the seeded catch-all `/api/{rest:*}` (authenticated).
- IAM type usable as an entity: `type Role { id: ID! name: String! … }` with `Query.role(id: ID!): Role` (`.github/graphql-spec/spec:1001`).

### 1.8 Contracts, tests, compose and load

- Contract snapshots: `.github/openapi-spec/spec.yaml`, `.github/graphql-spec/spec` (keys `make.generate_openapi_spec`, `make.generate_graphql_spec`, gates `make.validate_contract_snapshots`, `make.openapi_diff`, `make.graphql_diff`, `make.validate_openapi_spec`, `make.schemathesis_validate`).
- E2E: 34 cucumber features in `features/`, crate `tests/e2e`, in-process (`tower::oneshot`); gateway scenarios (`@gateway`) use in-process harnesses (`gateway_proxy.rs`, `gateway_state.rs` rebuilds a snapshot from DB state rows). CI job `gateway-e2e-tests` starts `iam-gateway valkey loki` and runs `make e2e-tests E2E_CMD="… -- --tags @gateway"`.
- Compose (`docker-compose.yml`): `app`, `iam-gateway` (profile `gateway`), `gateway-stub` (profile `gateway`, `python:3.13-alpine@sha256:…` running `scripts/ci/gateway-load-stub.py`, stdlib only, which already answers `POST /graphql`), `database`, `kafka`, `valkey`, `loki`, … No `networks:` are declared. Images must carry a version tag and a digest (`scripts/check-invariants.sh` rule (b)).
- Load: `tests/Load/scripts/{health,gateway-proxy,iam-management}.js`; `config.json.dist` endpoints with four profiles; only `/endpoints/health/*/threshold` pointers are protected; `tests/Load/utils/thresholdsBuilder.js` is protected; gateway scenarios use `utils/gatewayLoad.js`. `execute-load-test.sh` holds a per-scenario `case` of required env (not protected). The gateway load job is `.github/workflows/load-tests.yml:68-122` with `scripts/ci/gateway-load-{env,seed}.sh`.
- `deny.toml` (root; `.cargo/deny.toml` is a forbidden override) allows MIT, Apache-2.0 (and LLVM exception), BSD-2/3, ISC, Unicode-3.0, Zlib, CDLA-Permissive-2.0, crates.io only. It is cargo-deny and governs Rust crates in `Cargo.lock` only.
- `make image-scan` scans one image per call: the production image, or `IMAGE_TO_SCAN` when set (`Makefile:431-434`); Trivy `--severity HIGH,CRITICAL --exit-code 1 --ignorefile .trivyignore` (both `make/gates.mk` and `.trivyignore` protected). `quality.max_image_vulnerabilities_high_critical: 0`.
- `workspace.dsl`: containers `loadBalancer, gateway, database, kafka, valkey, loki, kubernetesApi, control`; external systems `userService, notificationService, upstreamServices, messageBroker`; `make.validate_architecture_model` checks crates against components only, so a container can be added freely.
- `docs/environment.md` must list exactly the variables read by the CLI `[env:]` help, the root compose files, `.env*`, `?=` make variables and `.cargo/config.toml` (`scripts/check-docs.sh` rule 5); `make/service.mk` holds service-specific targets and needs a row in `docs/make-targets-service.md`.

## 2. Surface this change touches

| Area | Files (indicative) |
| --- | --- |
| IAM domain | `state/key.rs`, `state/model.rs` (new state kinds), new `federation/` module (subgraph model, composition rules, supergraph printer), `route/fields.rs` (flag `federated`), reserved service names |
| IAM application | `graphql/` (subgraph SDL adapter), `command/create_graphql_permissions.rs` and GraphQL retirement (composition), new subgraph registration command and query, `gateway/openapi_merge/` (merged document), `gateway/snapshot_reads.rs` (supergraph type graph), `gateway/request_authorizer/federated.rs` |
| IAM infrastructure | `persistence/state_writer.rs` (new state rows), new migrations (`iam_subgraphs`, `iam_supergraphs`, `iam_routes.federated`), `policy_snapshot/` (decode new records), derived-state check |
| Composition root | `bootstrap/gateway/pipeline.rs` (docs hosts, federated routes), `bootstrap/gateway/internal.rs` (`/internal/supergraph.graphql`), `config.rs` (`GATEWAY_DOCS_HOSTS`), `graphql/schema.rs` (federation), `openapi.rs` (new routes) |
| Contracts | `.github/openapi-spec/spec.yaml`, `.github/graphql-spec/spec` |
| Local stack and CI | `docker-compose.yml` (`federation-router`, `federation-stub`), `config/upstream/*.json`, `deploy/federation-router/` (router configuration), `scripts/ci/federation-stub.py`, `.github/workflows/{tests,load-tests,security}.yml` |
| Tests | `features/iam_gateway_docs.feature`, `features/iam_gateway_federation.feature`, `tests/e2e/steps/*`, `tests/Load/scripts/gateway-federation.js`, `tests/Load/config.json.dist` |
| Docs | `docs/adr/0033-*.md`, `docs/adr/0034-*.md`, `docs/adr/README.md`, `docs/spikes/27-federation-router.md`, `docs/architecture.md`, `docs/operations.md`, `docs/environment.md`, `docs/federation-for-service-teams.md`, `docs/load-testing.md`, `workspace.dsl` |

## 3. Router choice

| Candidate | Licence | Runtime | Supergraph input | Fit |
| --- | --- | --- | --- | --- |
| Hive Gateway (The Guild) | MIT (UNVERIFIED for the pinned release) | Node.js container `ghcr.io/graphql-hive/gateway` (UNVERIFIED image name) | Standard Federation v2 supergraph SDL (`@link` + `join` v0.3) from a file or an HTTP URL with polling (UNVERIFIED flags `supergraph <url> --polling`) | Primary |
| Apollo Router | Elastic License 2.0 (source-available, not OSI-approved) | Rust binary container | Standard supergraph SDL from a file with hot reload, or Apollo Uplink | Fallback, only with a recorded owner approval of ELv2 |
| WunderGraph Cosmo Router | Apache-2.0 | Go binary container | Cosmo execution configuration produced by its own composition (`wgc router compose`, Node.js CLI); loading a plain supergraph SDL is UNVERIFIED and believed unsupported | Rejected: its input format would tie IAM's activation path to Cosmo's composition |
| Composition and query planning written in Rust | n/a | in the gateway | n/a | Query planning rejected (large, risky, duplicates an existing router). Composition of a restricted Federation v2 subset is accepted in IAM, see 3.2 |

### 3.1 Licence policy for a separately deployed container image

- `deny.toml` is enforced by cargo-deny over `Cargo.lock`; a container image that the compose stack and the cluster run beside the gateway is outside its reach. No company licence policy for images is recorded in the repository.
- > Assumption: the allow-list of `deny.toml` (OSI-approved permissive licences only) is the company's licence policy and is applied by analogy to every third-party component this repository ships or deploys, including container images. Hive Gateway (MIT) satisfies it. Apollo Router (ELv2) does not, although ELv2 permits internal self-hosting and forbids only offering the software as a managed service and circumventing licence keys; it stays a fallback that needs an owner decision recorded in ADR 0034 before use.
- > Assumption: composition tooling under ELv2 (`rover supergraph compose`, the Rust crate `apollo-federation`) is excluded for the same reason; `apollo-federation` would also fail `deny.toml` if added as a crate.

### 3.2 Supergraph composition and delivery

- The issue requires a composition error to be refused at activation with 422 (`POST /api/graphql-specs/{id}/permissions`) while the active supergraph stays unchanged. Activation is one PostgreSQL transaction in IAM (ADR 0018), so composition must run synchronously inside that command.
- OSI-licensed reference compositions are JavaScript libraries (`@theguild/federation-composition`, MIT; `@wundergraph/composition`, Apache-2.0; both UNVERIFIED for current versions). Calling one would add a Node.js service on the activation path with its own failure modes and no coverage or mutation gate.
- > Assumption: IAM composes the supergraph in Rust for a documented subset of Federation v2 — `@link` (federation v2.x), `@key` (including `resolvable: false`), `@shareable`, `@external` on key fields only — and refuses every other federation directive (`@requires`, `@provides`, `@override`, `@interfaceObject`, `@composeDirective`, `@inaccessible`, `@tag`, `@authenticated`, `@requiresScopes`, `@policy`, `@context`, `@fromContext`, `@cost`, `@listSize`) with a composition error. The rules are deliberately stricter than the reference composition (identical definitions for shared enums, inputs, scalars, unions, interfaces; identical field types and arguments; one key field set per entity resolvable in every contributing subgraph) so that every composed supergraph is satisfiable without a satisfiability checker. Justification: the 422-at-activation criterion, the licence policy and the repository's coverage and mutation gates. Query planning stays in the router.
- Output: the standard supergraph SDL (`@link` v1.0, `join` v0.3: `join__Graph` with `@join__graph(name, url)`, `@join__type(graph, key, resolvable)`, `@join__field(graph, external)`, `@join__implements`, `@join__unionMember`, `@join__enumValue`), printed deterministically (sorted types and fields) so that its hash is stable. Both Hive Gateway and Apollo Router read this format (UNVERIFIED for the pinned versions; Story 1.1 proves it).
- Delivery: IAM stores the composed supergraph in PostgreSQL (`iam_supergraphs`) and publishes it in the policy state as content-addressed chunks (same mechanism as catalogue chunks, ADR 0017). Each gateway serves its snapshot's supergraph on the internal listener at `GET /internal/supergraph.graphql` (ETag = supergraph hash); the router polls that URL. No schema registry and no file mount are needed, and no database read happens on the request path (ADR 0014).
- > Assumption: subgraph routing URLs are deployment data, not SDL content: a new admin resource `PUT /api/subgraphs/{service}` (`routingUrl`), `GET /api/subgraphs`, `DELETE /api/subgraphs/{service}` (with GraphQL parity, ADR 0021) registers a service as a subgraph. Only services with a registration and an active Federation v2 SDL join the supergraph. Per service the most recently activated active version is the subgraph SDL.
- Version pin: the router image is pinned in `docker-compose.yml` as `<image>:<version>@sha256:<digest>` (invariants rule (b) refuses a tag without a digest and `latest`). The digest is resolved in Story 1.1 and recorded in the spike note and ADR 0034.
- Image scan: `make image-scan IMAGE_TO_SCAN=<router image>` scans the router image with the same Trivy gate (HIGH and CRITICAL fail); no protected file changes. A security workflow step runs it after pulling the image. Risk: a Node.js base image may carry unfixed HIGH findings; the remedy order is a newer digest first, then (only for findings without a fix) a `.trivyignore` entry, which is a protected file and needs the `approved-config-change` label.

## 4. Authorization of federated requests

Options considered:

1. Gateway front-door check against the supergraph: the gateway parses the operation against the supergraph API schema, maps every selected coordinate to its owning subgraph(s) from the `join` directives and requires `gql:{owner}:{Type}.{field}`; deny is all or nothing (403) before any subgraph is called.
2. Per subgraph call: the router sends each subgraph fetch back through the gateway (east-west listener) and the existing per-service authorization decides each fetch; denials become router errors with partial data.
3. A coprocessor or authorizer callback from the router into the gateway per subgraph request.

Decision (recorded in ADR 0034): option 1. Reasons: one snapshot and one freshness proof decide the whole request (ADR 0024); no subgraph is called when the request is refused, so a multi-subgraph mutation never runs half-way; it reuses the analyzer, the limits, the parse budget, the decision log and the 403 problem semantics of today (ADR 0030 all-or-nothing); option 2 doubles authentication and latency and needs `_entities` special cases in every catalogue; option 3 depends on router-specific extension APIs (Hive Gateway plugins in TypeScript, Apollo coprocessors) and would tie the decision to one router.

Rules of the decision:

- A coordinate owned by several subgraphs (`@shareable` fields, entity key fields) needs the key of every owning service (fail closed, deterministic; the router's choice of subgraph cannot widen access).
- Coordinates owned by `iam`: root fields are decided by `IamAccessGuard` as today; non-root IAM fields reached through an entity reference are not decided at the gateway and IAM's entity resolver applies the same rule as the equivalent root query (defence in depth on the control plane, which authenticates the forwarded `Authorization` itself).
- Introspection on a federated route needs `gql:{svc}:__introspection` for every subgraph service.
- `_entities` and `_service` are not part of the supergraph API schema, so selecting them is an unknown operation (403).
- A deny answers 403 `application/problem+json` `/problems/permission_missing` for the whole request (the issue allows either form; the whole-request form keeps parity with ADR 0030 and the existing GraphQL routes). The denied coordinates go to the access decision log (ADR 0019), not to the response body.
- Freshness: the router's supergraph is fetched from a gateway, so it is never ahead of the gateway that published it; a request authorized against an older supergraph than the router executes fails closed for added or removed fields. The residual window (a field moved between subgraphs while pods disagree) is bounded by `T_hard` plus the router polling interval and is covered by subgraph-side authorization; it is recorded as a risk.

> Assumption: a federated route is a normal snapshot route with a new flag `federated` (requires `graphql`), whose `service` must be the reserved catalogue service `federation`; uploads under `federation` are refused with 403 like `iam`. The route's upstream is the router; it sets `forwardCredentials` so the router can forward `Authorization` to subgraphs that authenticate themselves (IAM).

## 5. Merged OpenAPI document

- Where it is built: IAM publishes, per service, the document of the most recently activated active OpenAPI version in the policy state (content-addressed chunks); the gateway composes the merged document per host from its snapshot (documents plus its own route table). This applies host and route mapping with exactly the table the gateway routes with, rebuilds implicitly on every activation, retirement and route change (new snapshot version), and keeps the request path free of database reads.
- > Assumption: one merged document per public host. Route keys are unique per host, so path keys cannot collide inside a document; the same path on two hosts (every template service exposes `/api/health`) would otherwise collide. `servers` holds `https://{host}`.
- Selection: an operation of service S is included when a route of S on the host covers its method and path template (matched with the gateway's own route table); operations no route exposes are omitted.
- Tags: one tag per service (`name` = service), every operation tagged with its service only.
- Components: every component name is prefixed `{service}.` (allowed by the OpenAPI component-name pattern) and every internal `$ref` is rewritten; this removes all clashes without conditional logic.
- Security: one `bearerAuth` scheme (`http`, `bearer`, `JWT`); an operation behind an anonymous route gets `security: []`, every other gets `bearerAuth`; service-level schemes and `servers` are dropped.
- Version: the output declares `openapi: 3.1.0`; schemas of 3.0 inputs are normalised (`nullable: true` → type union with `"null"`, boolean `exclusiveMinimum`/`exclusiveMaximum` → numeric form). > Assumption: other 3.0-only constructs are copied unchanged and listed as a known limitation in the service-team documentation.
- Size and caching: inputs are already bounded at 6 MiB each; > Assumption: a merged document above 32 MiB is not served (503 `docs_unavailable`, logged). The composed document is cached per (host, documents digest, route table version) with single-flight; the response carries a strong `ETag`, honours `If-None-Match` (304) and `Cache-Control: no-cache`.
- Serving and route conflicts: the public listener has no fixed routes, so a gateway-level `/api/docs` would shadow every upstream's own `/api/docs` (including the iam host's Swagger UI and catch-all). > Assumption: the gateway serves `GET`/`HEAD /api/docs`, `/api/docs/openapi.json` and `/api/docs/{*file}` itself only on the hosts listed in the new setting `GATEWAY_DOCS_HOSTS` (default empty, compose `localhost`); other hosts keep routing those paths to upstreams. The endpoints are anonymous, pass the per-IP guard and fail closed with 503 `iam_stale` like every route.

## 6. Load testing and budgets

- New k6 scenario `gateway-federation` (`tests/Load/scripts/gateway-federation.js`, `utils/gatewayLoad.js` `buildOptions`) mixing the federated query and the merged document GET, with its own `endpoints.gateway-federation` block in `config.json.dist`; existing thresholds stay unchanged and no protected pointer or file changes.
- > Assumption: initial p99 budgets for `kind:budgeted` requests are 150 ms smoke, 250 ms average, 1,000 ms stress, 1,500 ms spike at 20 / 200 / 400 / 400 rps (the federated path adds the router hop and two subgraph calls, one of which reads PostgreSQL); the merged document GET is budgeted at 50 ms p99 smoke from cache. Budgets may later only be tightened from the measured baseline (Story 6.5).

## 7. Risks

| Risk | Mitigation |
| --- | --- |
| Rust composition diverges from the reference composition | strict subset; golden supergraph fixtures; the e2e proof runs the real router on the composed output; unsupported directives refused explicitly |
| Router image carries HIGH/CRITICAL CVEs | pick the newest digest that scans clean; `.trivyignore` only with maintainer approval (protected) |
| Router does not start without a supergraph | gateway serves 503 until a supergraph exists; spike verifies retry behaviour; e2e waits up to 30 s for the first successful query |
| async-graphql 7.2.1 federation v2 export differs from expectations (`@link` output, `resolvable: false`) | spike Story 1.1 verifies before Story 4.1 |
| Supergraph drift between pods and router | router polls gateways; fail closed for unknown fields; subgraphs keep their own checks |
| Merged document memory on gateways | per-service 6 MiB cap, 32 MiB merged cap, cache bounded per host |
| Mutation budget per story | composition split into parser, two rule stories and printer so each adds about 20 mutants or fewer |
| E2E needs real containers | `@federation` scenarios run in a dedicated CI job against the compose stack and are excluded from the in-process default run |

## 8. Sources

- Repository files cited above (read in this session).
- Issue #27 body (requirements data).
- Product licences and router capabilities: prior knowledge, UNVERIFIED in this session; verified by Story 1.1 against the vendors' published documentation and the pinned image's licence metadata.

## 9. Open questions resolved

> Assumption: the bundle id is `27-serve-one-merged-openapi-document-and-a`, the branch slug.

> Assumption: the whole-request 403 form is chosen for a denied federated field (the issue allows it).

> Assumption: REST-only services join the federated graph through a thin subgraph layer they own; connector mappings are not supported in this issue and are documented as future work.

> Assumption: the stub subgraph is a stdlib-only Python script on the already pinned `python:3.13-alpine` image, like `gateway-load-stub.py`; it is test infrastructure, not production code, so it adds no image pin and no Rust crate.
