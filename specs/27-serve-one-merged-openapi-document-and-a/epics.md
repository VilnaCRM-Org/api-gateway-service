# Epics and Stories: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `create-epics-stories`. Inputs: `prd.md`, `architecture.md`. Revised on 2026-12-04 to the owner decisions A to E (`run-summary.md`): Hive Router as a loopback sidecar fed by a supergraph file, and the performance features of decision D. Stories 1.1 (spike, refocused on Hive Router), 1.3 (done), 2.2 (done) and 2.3 (in progress) keep their ids. Every story keeps the repository bars (NFR-1 to NFR-5: `make.tests_with_coverage` at 100 %, `make.mutation_tests_diff` with zero survivors, `make.lint_code`, `make.architecture`, `make.complexity`) in addition to the gates it names. Stories are sized for one implementer session and about 20 new mutants or fewer (the CI mutation matrix runs 30 mutants per shard).

## Epic 1: Decisions and verification of the federation tooling

Record the two architecture decisions and verify the third-party behaviour they rely on before any federation code is written.

### Story 1.1: Spike Hive Router and the async-graphql federation export

As a maintainer, I want Hive Router and the async-graphql Federation v2 export verified and measured, so that ADR 0034 and the federation stories rest on checked facts. The story writes `docs/spikes/27-federation-router.md` only (no production code): the pinned Hive Router release and digest (`ghcr.io/graphql-hive/router`), its licence as published in the image metadata and the repository, the configuration that loads a supergraph from a file with `poll_interval` and reloads it on change, the behaviour without a supergraph file at start and with an invalid file, the header propagation configuration, the health and readiness endpoints, whether it can listen on a Unix domain socket, its connection pool and HTTP/2 settings toward subgraphs, its worker-thread setting, the acceptance of a hand-written `join` v0.3 supergraph with two subgraphs and an entity, local measurements (idle and loaded RSS, the added latency of the router hop over loopback), the licence and supergraph input of the fallback Cosmo Router, and the SDL that async-graphql 7.2.1 exports with `enable_federation()` for an entity with `@key(fields: "id")` and `resolvable: false`. Covers: FR-9, FR-18, FR-28, NFR-8, NFR-12, NFR-16, NFR-17.

**Acceptance Criteria:**
- **Given** the spike note, **When** a reviewer reads it, **Then** it names the router image as `ghcr.io/graphql-hive/router:<version>@sha256:<digest>`, its licence identifier and the source of each verified fact, and marks anything it could not verify as UNVERIFIED.
- **Given** a hand-written `join` v0.3 supergraph of two subgraphs with one entity in a file, **When** the pinned router loads it through its file source with a `poll_interval` and the file is then replaced by an atomic rename, **Then** the note records the query, the subgraph requests the router sent, the response with data from both, and the reload without a restart.
- **Given** the router configuration, **When** the router starts without the supergraph file and when the file is invalid, **Then** the note records the readiness answers and whether the last good supergraph keeps serving.
- **Given** the router on loopback and a throwaway subgraph, **When** a fixed query is sent 1,000 times directly to the subgraph and through the router, **Then** the note records the idle and loaded RSS, the added p50 and p99 latency of the router hop, and whether a Unix domain socket listener and HTTP/2 toward subgraphs are supported.
- **Given** an async-graphql schema with `enable_federation()` and an entity, **When** its federation SDL is exported, **Then** the note records the exported `@link` line and directive forms, and whether `resolvable: false` is supported.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** none

### Story 1.2: Record ADR 0034 on the federation router, composition and authorization

As a security reviewer, I want the router choice, its deployment, the composition and delivery of the supergraph, the authorization of federated requests and the fast path recorded, so that implementers and service teams follow one decision. The story writes `docs/adr/0034-federation-router-composition-and-authorization-of-federated-requests.md` and its row in `docs/adr/README.md` (including the count sentence), from `research.md` sections 3, 4, 10, 11 and 12 and the spike note. Covers: FR-19, NFR-12, NFR-15.

**Acceptance Criteria:**
- **Given** the ADR, **When** it is read, **Then** it compares Hive Router, Cosmo Router, Apollo Router, Grafbase Gateway, Hive Gateway and planning in Rust, cites the published benchmarks with their vendor bias and the many-plans result, states the licence policy applied to container images, chooses Hive Router with Cosmo Router as the fallback, drops Apollo Router and excludes Grafbase, and records the digest pin and the image scan.
- **Given** the ADR, **When** it is read, **Then** it states the supported Federation v2 subset, the composition triggers (activation, retirement, registration change), the 422 problem `/problems/supergraph-composition-failed`, the delivery through the policy state, the router as a loopback sidecar per gateway pod fed by the gateway's atomically written supergraph file, and the router readiness gating the pod readiness.
- **Given** the ADR, **When** it is read, **Then** it states the front-door authorization rules (key of every owning subgraph, IAM root fields through the IAM access guard, introspection rule, whole-request 403, fail closed), the fast path (trusted documents, authorization plans cached per operation and supergraph hash, router bypass, compression at the edge) and supersedes the "not federated" assumption of `specs/8-iam-scaffolding-and-spikes/research.md` for federated routes only.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 1.1

### Story 1.3: Record ADR 0033 on the merged OpenAPI document

As a frontend developer, I want the build, publication and conflict rules of the merged document recorded, so that its shape is predictable. The story writes `docs/adr/0033-merged-openapi-document-served-by-the-gateway.md` and its row in `docs/adr/README.md`. Covers: FR-19.

**Acceptance Criteria:**
- **Given** the ADR, **When** it is read, **Then** it states that IAM publishes the latest active document per service in the policy state and the gateway composes one document per docs host from its snapshot and route table, with the rejected alternatives (control-plane build, one global document, fixed gateway routes on every host).
- **Given** the ADR, **When** it is read, **Then** it states the conflict rules: `{service}.` component prefix with `$ref` rewrite, one tag per service, `servers` per host, one `bearerAuth` scheme, `security: []` for anonymous routes, 3.0 → 3.1 normalisation, the 32 MiB cap, `ETag` and 304, and `GATEWAY_DOCS_HOSTS`.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** none

## Epic 2: Merged OpenAPI document

Publish the active documents to every gateway and serve one composed document per docs host.

### Story 2.1: Publish the latest active OpenAPI document per service in the policy state

As a gateway operator, I want each gateway's snapshot to hold the active OpenAPI document of every service, so that the merged document is built without a database read. Adds the state kinds `openapi/{svc}/manifest` and `openapi/{svc}/{hash}/{chunk}` (domain), writes them in the activation and retirement transaction (`state_writer.rs`), decodes them in the snapshot builder and covers them in the derived-state check. Covers: FR-6, NFR-6, NFR-11.

**Acceptance Criteria:**
- **Given** a service whose OpenAPI version is activated, **When** the activation commits, **Then** the outbox holds a manifest naming the content hash and chunks of at most 1 MiB for that document, in the same transaction and policy version.
- **Given** two active versions of a service, **When** the state is written, **Then** the manifest names the most recently activated one.
- **Given** the only active version is retired, **When** the retirement commits, **Then** the manifest becomes a tombstone and a rebuilt snapshot holds no document for that service.
- **Given** state rows in the database, **When** the gateway snapshot is rebuilt from them, **Then** it exposes each service's document text and hash, and a mismatching chunk digest withdraws the snapshot.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.sqlx_prepare` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 1.3

### Story 2.2: Prefix component names and rewrite references per service

As a frontend developer, I want component names of different services never to clash, so that the merged document is valid. Adds `ComponentPrefixer` in `iam-application` `gateway/openapi_merge/` over `async_graphql::Value`. Covers: FR-3.

**Acceptance Criteria:**
- **Given** a document of service `core` with `components.schemas.Project` and a `$ref` `#/components/schemas/Project`, **When** it is prefixed, **Then** the component is `core.Project` and every `$ref` to it, at any depth, reads `#/components/schemas/core.Project`.
- **Given** components of every kind (schemas, responses, parameters, examples, requestBodies, headers, links, callbacks, pathItems), **When** they are prefixed, **Then** each is renamed and referenced consistently, and `securitySchemes` are dropped.
- **Given** a `$ref` that is not internal or names a missing component, **When** it is prefixed, **Then** it is left unchanged and reported in the result so the caller can log it.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 1.3

### Story 2.3: Normalise OpenAPI 3.0 schemas to 3.1

As a frontend developer, I want the merged document to be valid OpenAPI 3.1 even when a service still publishes 3.0, so that tooling reads it. Adds `SchemaNormalizer` in `gateway/openapi_merge/`. Covers: FR-3.

**Acceptance Criteria:**
- **Given** a 3.0 schema `{type: string, nullable: true}`, **When** it is normalised, **Then** it reads `{type: [string, "null"]}` and `nullable` is gone.
- **Given** a 3.0 schema with `minimum: 1, exclusiveMinimum: true` (and the maximum form), **When** it is normalised, **Then** it reads `exclusiveMinimum: 1` without `minimum`.
- **Given** a 3.1 document, **When** it is normalised, **Then** it is unchanged.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 1.3

### Story 2.4: Assemble the merged document for one host

As a frontend developer, I want one OpenAPI 3.1 document per host listing the operations the gateway exposes there, so that I have a single reference. Adds `MergedDocumentAssembler` (operation selection through a route-coverage predicate, tags, servers, security, info, paths merge) using Stories 2.2 and 2.3. Covers: FR-1, FR-3.

**Acceptance Criteria:**
- **Given** documents of services `core` and `user` and a predicate that covers some of their operations on host `api.example`, **When** the document is assembled, **Then** `openapi` is `3.1.0`, `servers` is `[{url: "https://api.example"}]`, `paths` holds exactly the covered operations, `tags` holds `core` and `user`, and each operation's `tags` is its service only.
- **Given** an operation behind an anonymous route, **When** the document is assembled, **Then** it carries `security: []`, and every other operation carries `[{bearerAuth: []}]` with one `bearerAuth` scheme (`http`, `bearer`, `JWT`).
- **Given** two services with operations on the same path and different methods on one host, **When** the document is assembled, **Then** the path item holds both operations.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 2.2, 2.3

### Story 2.5: Prebuild and serve the merged document on the docs hosts of the public listener

As a frontend developer, I want `GET /api/docs/openapi.json` on the public gateway listener answered from a document built before anyone asks, so that I can fetch the current document quickly. Adds `GATEWAY_DOCS_HOSTS` (config, `docs/environment.md` row) and `bootstrap/gateway/docs.rs`: whenever an applied snapshot changes the documents digest or the route-table version, the merged document of every docs host is rebuilt off the request path (route-coverage predicate from the snapshot route table) and swapped in atomically with its sha256 `ETag`; requests never build it. The endpoint answers `If-None-Match` and `HEAD`, enforces the 32 MiB cap and is answered after the freshness check and the per-IP guard and before route lookup. Covers: FR-1, FR-2, FR-4, FR-15, NFR-6, NFR-11, NFR-13.

**Acceptance Criteria:**
- **Given** a docs host and two services with active documents and routes on it, **When** `GET /api/docs/openapi.json` is sent to the public listener, **Then** it returns 200 `application/json` with both services' paths and tags, a strong `ETag` and `Cache-Control: no-cache`.
- **Given** the same request with `If-None-Match` equal to the `ETag`, **When** it is sent, **Then** it returns 304 without a body; **and given** a new snapshot that retires one service, **When** the request is sent again, **Then** it returns 200 without that service's paths.
- **Given** a snapshot applied with a changed documents digest or route-table version, **When** the first request after it arrives, **Then** the document was already rebuilt (the build counter increased before the request and does not increase during it); **and given** a snapshot that changes neither, **Then** no rebuild runs.
- **Given** a host not listed in `GATEWAY_DOCS_HOSTS`, **When** `GET /api/docs/openapi.json` is sent, **Then** the request is routed through the snapshot route table as before.
- **Given** a stale snapshot, **When** the docs endpoint is called, **Then** it returns 503 `iam_stale`; **and given** a composed document above 32 MiB, **Then** it returns 503 `docs_unavailable`.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 2.1, 2.4

### Story 2.6: Serve the HTML viewer at GET /api/docs on docs hosts

As a frontend developer, I want a browsable viewer of the merged document, so that I can read it without tools. Serves the vendored `utoipa-swagger-ui` page and assets under `/api/docs` and `/api/docs/{*file}` on docs hosts, pointing at `/api/docs/openapi.json`, with a restrictive `Content-Security-Policy`. Covers: FR-5.

**Acceptance Criteria:**
- **Given** a docs host, **When** `GET /api/docs` is sent, **Then** it returns 200 `text/html` whose configuration loads `/api/docs/openapi.json`, with a `Content-Security-Policy` header.
- **Given** a docs host, **When** a viewer asset under `/api/docs/` is requested, **Then** it returns 200 with its content type; an unknown asset returns 404 problem+json.
- **Given** a host not listed in `GATEWAY_DOCS_HOSTS`, **When** `GET /api/docs` is sent, **Then** the request is routed through the snapshot route table.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 2.5

### Story 2.7: Prove the merged document end to end

As a maintainer, I want cucumber scenarios for issue criteria 1 and 2, so that the behaviour is guarded. Adds `features/iam_gateway_docs.feature` (tag `@gateway`) with steps in `tests/e2e/steps/` that register two services' OpenAPI specs and routes through the IAM API, rebuild the gateway snapshot from the database state rows and call the public pipeline in process. Covers: FR-1, FR-2, FR-5, FR-21.

**Acceptance Criteria:**
- **Given** two services with active OpenAPI specifications routed on a docs host, **When** `GET /api/docs/openapi.json` is sent to the public gateway listener, **Then** it returns 200 `application/json` with an OpenAPI 3.1 document whose `paths` contain both services' operations and whose `tags` name both services.
- **Given** one of them retired through `POST /api/openapi-specs/{id}/retirement`, **When** the next `GET /api/docs/openapi.json` is sent, **Then** it returns 200 and its `paths` no longer contain that service's operations.
- **Given** the running service, **When** `GET /ping` is sent, **Then** it returns 200.
- **Given** the change, **When** `make.e2e_tests` runs (default suite and `--tags @gateway`), **Then** it passes.

**Depends on:** 2.6

### Story 2.8: Precompress the merged document and negotiate the encoding

As a frontend developer, I want the merged document served compressed without the gateway compressing it per request, so that a large document downloads fast at no CPU cost on the request path. When Story 2.5 rebuilds a document it also stores its gzip and br encodings (built once, off the request path, with `async-compression` in `crates/service`); a request picks the representation by `Accept-Encoding` (q-values honoured, identity as the fallback), with `Content-Encoding`, `Vary: Accept-Encoding` and a strong `ETag` per representation. Covers: FR-27, NFR-16.

**Acceptance Criteria:**
- **Given** a prebuilt document, **When** `GET /api/docs/openapi.json` is sent with `Accept-Encoding: br, gzip`, **Then** it returns the br bytes with `Content-Encoding: br` and `Vary: Accept-Encoding`, and the decoded body equals the identity body.
- **Given** `Accept-Encoding: gzip;q=1, br;q=0`, **When** it is sent, **Then** gzip is returned; **and given** no `Accept-Encoding` or only unsupported encodings, **Then** the identity body is returned without `Content-Encoding`.
- **Given** a representation's `ETag` in `If-None-Match`, **When** the same encoding is requested, **Then** it returns 304; **and given** the identity `ETag` with `Accept-Encoding: br`, **Then** it returns 200 with the br representation.
- **Given** many requests for the same document, **When** they are served, **Then** the compression counter does not increase (no per-request compression).
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.check_security` run, **Then** they pass (licences of the new crates accepted by `deny.toml`; a refusal is escalated, never fixed by editing the protected file).

**Depends on:** 2.5

## Epic 3: Supergraph composition in IAM

Compose a Federation v2 supergraph from the registered subgraph SDLs, refuse what does not compose and hand the result to every router through its gateway.

### Story 3.1: Model and parse Federation v2 subgraph SDL

As a service team, I want IAM to read my Federation v2 subgraph SDL, so that it can join the supergraph. Adds the domain model `SubgraphSchema`, `SubgraphName`, the port `SubgraphSchemaParser` and the adapter `AsyncGraphQlSubgraphParser`; the catalogue parser accepts the same SDL (schema extension with `@link`, federation directives) and derives keys as before. Covers: FR-9.

**Acceptance Criteria:**
- **Given** an SDL with `extend schema @link(url: "https://specs.apollo.dev/federation/v2.3", import: ["@key", "@shareable", "@external"])` and `type Project @key(fields: "id") { id: ID! name: String! }`, **When** it is parsed, **Then** the model holds the type, its fields, the key field set with `resolvable` true, and no error.
- **Given** an SDL without the federation `@link`, **When** it is parsed as a subgraph, **Then** the result is the error `NOT_FEDERATION_V2`; **and given** a directive outside the subset (`@requires`, `@override`, …), **Then** the error is `UNSUPPORTED_DIRECTIVE` naming the coordinate.
- **Given** a Federation v2 subgraph SDL, **When** it is uploaded through `POST /api/graphql-specs` for service `stub`, **Then** the answer is 201 and the derived keys include `gql:stub:Project.name`.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 1.2

### Story 3.2: Compose subgraphs: definition and type rules

As an operator, I want definitions that disagree between subgraphs refused, so that the supergraph is consistent. Adds the first half of `SupergraphComposer` in the domain: type-kind consistency, identical enums, inputs, scalars, unions and interfaces, identical field types and arguments, graph-name uniqueness, with `CompositionError` values. Covers: FR-8, FR-9.

**Acceptance Criteria:**
- **Given** type `Status` as an enum in one subgraph and an object in another, **When** they are composed, **Then** the error `TYPE_KIND_MISMATCH` names both subgraphs and `Status`.
- **Given** a field `Project.name` typed `String!` in one subgraph and `String` in another, **When** they are composed, **Then** the error is `FIELD_TYPE_MISMATCH` naming the coordinate; **and given** different arguments, **Then** `ARGUMENT_MISMATCH`.
- **Given** an enum or input with different members in two subgraphs, **When** they are composed, **Then** the error is `DEFINITION_MISMATCH`; **and given** two services whose graph names collide after normalisation, **Then** `GRAPH_NAME_CONFLICT`.
- **Given** subgraphs with identical shared definitions, **When** they are composed, **Then** no error is reported, and every error list is sorted deterministically.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 3.1

### Story 3.3: Compose subgraphs: sharing, entity and key rules

As an operator, I want every composed supergraph to be executable, so that the router never meets an unsatisfiable query. Adds the second half of `SupergraphComposer`: field sharing (`@shareable`), root-field conflicts, entity keys (one key field set, resolvable in every contributing subgraph), `@external` on key fields only, and the owner set per coordinate. Covers: FR-8, FR-9.

**Acceptance Criteria:**
- **Given** a non-entity field defined in two subgraphs without `@shareable` in both, **When** they are composed, **Then** the error is `INVALID_FIELD_SHARING`; **and given** a root field in two subgraphs without `@shareable`, **Then** `ROOT_FIELD_CONFLICT`.
- **Given** an entity whose key field sets differ between subgraphs, **When** they are composed, **Then** the error is `KEY_MISMATCH`; **and given** a subgraph that adds fields to an entity without a resolvable key, **Then** `UNRESOLVABLE_ENTITY`.
- **Given** `@external` on a non-key field, **When** it is composed, **Then** the error is `EXTERNAL_NOT_KEY`.
- **Given** the stub subgraph (`Project @key(fields: "id")`, `Role @key(fields: "id", resolvable: false)`) and an IAM subgraph with `Role @key(fields: "id")`, **When** they are composed, **Then** composition succeeds and the owners of `Role.name` are `{iam}` and of `Role.id` are `{iam, stub}`.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 3.2

### Story 3.4: Print the supergraph SDL

As a router operator, I want a standard supergraph SDL, so that the router reads it unchanged. Adds the deterministic printer (`link` v1.0, `join` v0.3, sorted types and fields, routing URLs in `@join__graph`) and the size bound. Covers: FR-9, NFR-11.

**Acceptance Criteria:**
- **Given** the composed stub and IAM subgraphs, **When** the supergraph is printed, **Then** it equals the golden fixture and holds `join__Graph` values `IAM` and `STUB` with their names and routing URLs, `@join__type(graph:, key:)` per contributing subgraph and `@join__field` where ownership is partial.
- **Given** the same subgraphs in a different input order, **When** the supergraph is printed, **Then** the text is byte-identical.
- **Given** a supergraph above 8 MiB, **When** it is printed, **Then** the result is the error `SUPERGRAPH_TOO_LARGE`.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 3.3

### Story 3.5: Persist subgraph registrations and the active supergraph

As an operator, I want subgraph registrations and the composed supergraph stored, so that composition has its inputs and the last good supergraph survives. Adds the `SubgraphRegistration` aggregate with `RoutingUrl`, migrations `iam_subgraphs` and `iam_supergraphs` (at most one active row), the repositories and the unit-of-work support for writing a new active supergraph. Covers: FR-7, FR-8.

**Acceptance Criteria:**
- **Given** a routing URL that is not `http` or `https`, carries user info or a fragment, or exceeds 2,048 bytes, **When** a registration is created, **Then** it is refused with a validation error naming `routingUrl`.
- **Given** a registration saved and read back, **When** the repository is queried, **Then** it returns the service, routing URL and timestamps; **and given** a second save for the same service, **Then** the routing URL is replaced.
- **Given** a unit-of-work change carrying a supergraph, **When** it commits, **Then** exactly one active supergraph row exists with its hash, SDL and policy version; **and given** the change rolls back, **Then** the previous active row is unchanged.
- **Given** the change, **When** `make.setup_test_db`, `make.integration_tests`, `make.sqlx_prepare` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 3.4

### Story 3.6: Compose the supergraph at GraphQL activation and retirement

As an operator, I want a subgraph SDL that does not compose refused at activation, so that the active supergraph never breaks. Adds the application service `ComposeSupergraph` (registrations plus each registered service's latest active Federation v2 SDL, candidate substituted) and hooks it into `POST /api/graphql-specs/{id}/permissions` and `POST /api/graphql-specs/{id}/retirement` for registered services, with the problem `/problems/supergraph-composition-failed` (422, `errors`) and its GraphQL mapping. Covers: FR-8.

**Acceptance Criteria:**
- **Given** registered services `iam` and `stub` with a composing active supergraph and a new `stub` version whose `Role` key differs, **When** `POST /api/graphql-specs/{id}/permissions` activates it, **Then** the answer is 422 `application/problem+json` of type `/problems/supergraph-composition-failed` whose `errors` name `KEY_MISMATCH`, the subgraph and the coordinate, and the active supergraph, the catalogue and the policy version are unchanged.
- **Given** a composing new version, **When** it is activated, **Then** the answer is 201 and the active supergraph row holds the new hash in the same policy version.
- **Given** a service that is not registered as a subgraph, **When** its GraphQL version is activated, **Then** no composition runs and the answer is as before.
- **Given** the same activation through the GraphQL mutation, **When** composition fails, **Then** the error carries `extensions.code` `VALIDATION_FAILED` and the same `errors`.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 3.5

### Story 3.7: Register and remove subgraphs through REST and GraphQL

As an administrator, I want to register a service as a subgraph with its routing URL, so that it joins the supergraph. Adds the commands and query, `PUT /api/subgraphs/{service}`, `GET /api/subgraphs`, `DELETE /api/subgraphs/{service}`, the GraphQL twins `registerSubgraph`, `removeSubgraph` and `subgraphs`, IAM grant keys and access-guard rows (`iam:subgraph:read`, `iam:subgraph:write`), audit records, recomposition through `ComposeSupergraph`, and regenerated contract snapshots. Covers: FR-7, FR-8, NFR-9.

**Acceptance Criteria:**
- **Given** an administrator token, **When** `PUT /api/subgraphs/stub` is sent with a valid `routingUrl`, **Then** the answer is 200 with the registration and the active supergraph is recomposed when `stub` has an active Federation v2 SDL; the same mutation through GraphQL returns an equal answer.
- **Given** a registration whose recomposition fails, **When** it is saved or removed, **Then** the answer is 422 `/problems/supergraph-composition-failed` and nothing changes.
- **Given** a token without `iam:subgraph:write`, **When** `PUT` or `DELETE` is sent, **Then** the answer is 403 problem+json; **and given** no token, **Then** 401.
- **Given** the contract change, **When** `make.generate_openapi_spec`, `make.generate_graphql_spec`, `make.validate_contract_snapshots`, `make.openapi_diff` and `make.graphql_diff` run, **Then** the snapshots are regenerated and no breaking change is reported.
- **Given** the change, **When** `make.integration_tests`, `make.e2e_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 3.6

### Story 3.8: Publish the supergraph in the policy state

As a gateway operator, I want each gateway's snapshot to hold the active supergraph, so that authorization and the router use the same text. Adds the state kinds `supergraph/manifest` and `supergraph/{hash}/{chunk}`, writes them in every change that composes, decodes them in the snapshot builder and covers them in the derived-state check. Covers: FR-10, NFR-6, NFR-11.

**Acceptance Criteria:**
- **Given** an activation that composes a new supergraph, **When** it commits, **Then** the outbox holds a supergraph manifest with the hash and chunks of at most 1 MiB in the same policy version.
- **Given** state rows in the database, **When** the gateway snapshot is rebuilt, **Then** it exposes the supergraph text and hash, and a mismatching chunk digest withdraws the snapshot.
- **Given** no registered subgraph, **When** the snapshot is rebuilt, **Then** it holds no supergraph.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.sqlx_prepare` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 3.7

### Story 3.9: Write the applied supergraph to the router sidecar's file

As a router operator, I want each gateway to hand its own router sidecar exactly the supergraph it authorizes against, so that the router is never ahead of the gateway. Replaces the polling endpoint `GET /internal/supergraph.graphql` of the first plan (not built). Adds the setting `GATEWAY_SUPERGRAPH_FILE` (path on the volume shared with the router; empty disables it; `docs/environment.md` row) and `bootstrap/gateway/supergraph_file.rs`: after the apply thread publishes a snapshot whose supergraph hash differs from the last one written, a task off the request path writes the SDL to a temporary file in the same directory and renames it over the target; the metric `iam_gateway_supergraph_file_writes_total{outcome}`, the gauge `iam_gateway_supergraph_info{hash}` and a log entry per write serve diagnostics. Covers: FR-10, NFR-6, NFR-19.

**Acceptance Criteria:**
- **Given** a snapshot with a supergraph applied and `GATEWAY_SUPERGRAPH_FILE` set, **When** the writer runs, **Then** the file holds the snapshot's SDL byte for byte, its sha256 equals the snapshot's supergraph hash, `iam_gateway_supergraph_info` carries that hash, and no temporary file remains.
- **Given** a new snapshot with the same supergraph hash, **When** it is applied, **Then** the file is not rewritten (modification time unchanged); **and given** a different hash, **Then** the file is replaced by a rename and a reader never observes a partial file.
- **Given** a snapshot without a supergraph, **When** it is applied, **Then** no file is created; **and given** a stale snapshot, **Then** the last written file stays in place.
- **Given** a directory the gateway cannot write, **When** a write fails, **Then** the failure is logged and counted, `/internal/ready` reports not ready until a later write succeeds, and the next applied snapshot retries.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 3.8

## Epic 4: Subgraphs for the end-to-end proof

Expose IAM's schema as a Federation v2 subgraph and add a stub service subgraph to the local stack.

### Story 4.1: Expose IAM's GraphQL schema as a Federation v2 subgraph

As a frontend developer, I want IAM data reachable through the federated graph, so that a query can join it with another service. Enables federation in `crates/service/src/graphql/schema.rs`, makes `Role` an entity keyed by `id` whose reference resolver calls the `Query.role` use case with the same access rule, makes `iam_sdl()` export the Federation v2 SDL that IAM registers for itself, and regenerates the GraphQL snapshot. Covers: FR-17, NFR-9.

**Acceptance Criteria:**
- **Given** IAM's schema, **When** `{ _service { sdl } }` is executed in process, **Then** the SDL carries the federation `@link` and `type Role @key(fields: "id")`.
- **Given** an `_entities` request for `Role` representations with a token that may read roles, **When** it is executed, **Then** the roles are returned; **and given** a token that may not, **Then** the entity field returns `extensions.code` `FORBIDDEN` and no role data.
- **Given** the iam host's `POST /api/graphql` route through the gateway, **When** a client selects `_entities` or `_service`, **Then** the answer is 403 problem+json.
- **Given** the schema change, **When** `make.generate_graphql_spec`, `make.validate_contract_snapshots` and `make.graphql_diff` run, **Then** the snapshot is regenerated and no breaking change is reported.
- **Given** the change, **When** `make.unit_tests`, `make.e2e_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 1.1, 3.1

### Story 4.2: Add a stub service subgraph to the local stack

As a maintainer, I want a second subgraph in compose, so that the end-to-end proof crosses two services. Adds `scripts/ci/federation-stub.py` (stdlib only), its SDL `config/federation/stub-subgraph.graphql` (`Project @key(fields: "id") { id name ownerRole: Role }`, `Role @key(fields: "id", resolvable: false) { id }`, `Query.projects`), the compose service `federation-stub` (profile `gateway`, the already pinned `python:3.13-alpine` digest) and the call counter `GET /calls`. Covers: FR-18.

**Acceptance Criteria:**
- **Given** the stub running, **When** `{ _service { sdl } }` is posted, **Then** it returns the SDL file unchanged.
- **Given** the stub running, **When** `{ projects { id name ownerRole { id } } }` or an `_entities` request for `Project` is posted, **Then** it returns the canned data in the requested shape, and `GET /calls` counts every GraphQL request.
- **Given** the compose change, **When** `make.validate_invariants` and `make.docs_check` run, **Then** both pass (image pinned with tag and digest, every compose variable documented).

**Depends on:** 1.1

## Epic 5: Federated GraphQL endpoint through the gateway

Route `POST /graphql` to the loopback router sidecar with authentication, revocation, limits and federated authorization in front.

### Story 5.1: Add the federated route flag and the reserved service federation

As an administrator, I want to mark a GraphQL route as federated, so that the gateway authorizes it against the supergraph. Adds the flag `federated` to the route domain (requires `graphql`; service must be `federation`), the migration `iam_routes.federated`, the route REST and GraphQL DTOs, `RouteState` (default false for existing records), the reserved catalogue service `federation` (spec uploads 403) and regenerated contract snapshots. Covers: FR-16, NFR-9.

**Acceptance Criteria:**
- **Given** a route draft with `federated: true` and `graphql: false`, or with a service other than `federation`, **When** it is created, **Then** the answer is 422 problem+json naming the field.
- **Given** a valid federated route, **When** it is created and read back through REST and GraphQL, **Then** both answers carry `federated: true`, and the state record carries the flag.
- **Given** a state record written before this change, **When** the snapshot decodes it, **Then** the route is not federated.
- **Given** `POST /api/openapi-specs` or `POST /api/graphql-specs` for service `federation`, **When** it is sent, **Then** the answer is 403.
- **Given** the contract change, **When** `make.sqlx_prepare`, `make.validate_contract_snapshots`, `make.openapi_diff`, `make.graphql_diff` and `make.tests_with_coverage` run, **Then** they pass with no breaking change.

**Depends on:** 1.2

### Story 5.2: Build the federated type graph from the snapshot supergraph

As the gateway, I want the supergraph's types, return types, possible types and owners in memory, so that federated operations can be analysed. Adds `FederatedTypeGraph` in `gateway/snapshot_reads.rs`, parsed from the supergraph's `join` directives and cached per supergraph hash. Covers: FR-14.

**Acceptance Criteria:**
- **Given** the golden supergraph of Story 3.4 in a snapshot, **When** the type graph is read, **Then** `Query.projects` returns `[Project!]!` owned by `stub`, `Project.ownerRole` returns `Role` owned by `stub`, and `Role.name` is owned by `iam`.
- **Given** the same supergraph hash read twice, **When** the type graph is read, **Then** it is parsed once.
- **Given** a snapshot without a supergraph, **When** the type graph is read, **Then** the result is absent.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 3.8

### Story 5.3: Authorize federated operations against the supergraph

As a security reviewer, I want every selected field of a federated operation checked against its owning subgraph's key, so that a cross-service query cannot widen access. Adds `FederatedRequestAuthorizer` reusing the document analyzer and limits. Covers: FR-14.

**Acceptance Criteria:**
- **Given** a principal with `gql:stub:*`, **When** `{ projects { name ownerRole { id name } } }` is authorized, **Then** it is allowed (`Role.id` needs the stub key; `Role.name` is IAM-owned and non-root, decided by IAM).
- **Given** a principal without `gql:stub:Project.name`, **When** the same operation is authorized, **Then** it is denied as `permission_missing` and the decision log names the missing coordinate.
- **Given** a field owned by two subgraphs, **When** the principal holds the key of only one owner, **Then** it is denied; **and given** an IAM root field, **Then** the IAM access guard decides it.
- **Given** an introspection query, **When** the principal lacks one subgraph's `__introspection` key, **Then** it is denied; **and given** `_entities` or an unknown field, **Then** it is denied as `unknown_operation`.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 5.2

### Story 5.4: Route federated GraphQL requests through the pipeline to the local router

As a frontend developer, I want `POST /graphql` authenticated, limited and authorized by the gateway before it reaches the router, so that the security guarantees of the gateway hold. Wires federated routes in `pipeline.rs` to `FederatedRequestAuthorizer`, keys the document cache by supergraph hash and forwards to the local router endpoint of the new setting `GATEWAY_ROUTER_URL` (a loopback `http://127.0.0.1:<port>` URL; pooled keep-alive HTTP/1.1 connections; the route's upstream still supplies timeouts, limits and `forwardCredentials`; `docs/environment.md` row). Covers: FR-12, FR-13, FR-14, FR-15, NFR-6, NFR-7.

**Acceptance Criteria:**
- **Given** a federated route and no `Authorization` header, **When** `POST /graphql` is sent, **Then** the answer is 401 `application/problem+json` and the fake router receives no request.
- **Given** a token whose session was revoked in the snapshot, **When** `POST /graphql` is sent, **Then** the answer is 401 `application/problem+json`.
- **Given** a denied operation, **When** it is sent, **Then** the answer is 403 `application/problem+json` `/problems/permission_missing` and the router receives no request; **and given** an allowed one, **Then** the fake router at `GATEWAY_ROUTER_URL` receives the original body with the forwarded identity headers and `Authorization` over a reused connection.
- **Given** a snapshot without a supergraph, **When** a federated request is sent, **Then** the answer is 403 `unknown_service`; **and given** a stale snapshot, **Then** 503 `iam_stale`; rate limit and body limit answer 429 and 413 as on GraphQL routes; **and given** a `GATEWAY_ROUTER_URL` whose host is not a loopback address, **Then** the gateway refuses to start with a configuration error.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 5.1, 5.3

### Story 5.5: Run Hive Router as a loopback sidecar of the gateway in the compose stack

As a maintainer, I want one router per gateway running locally, reachable only from its gateway, so that federated queries execute. Adds the compose service `federation-router` (Hive Router, `tag@sha256` from the spike, profile `gateway`, `network_mode: service:iam-gateway` so it shares the gateway's network namespace and listens on `127.0.0.1` only, no `ports:`), the named volume `iam-gateway-supergraph` (read-write in `iam-gateway` at the directory of `GATEWAY_SUPERGRAPH_FILE`, read-only in the router), the router configuration `deploy/federation-router/router.config.yaml` (file source with `poll_interval`, propagation of `authorization`, `x-request-id` and `x-iam-*`, subgraph timeouts), `GATEWAY_ROUTER_URL` and `GATEWAY_SUPERGRAPH_FILE` for `iam-gateway`, the compose variables in `docs/environment.md`, and a seed of the upstream (`forwardCredentials`), the federated route `POST /graphql` and the subgraph registrations for the local stack. A further gateway service in compose gets its own router service. Covers: FR-11, FR-18, NFR-7, NFR-8, NFR-13, NFR-15.

**Acceptance Criteria:**
- **Given** the stack with the `gateway` profile and the seed applied, **When** the router starts, **Then** it loads the supergraph from the shared file and reports ready within 30 s; **and given** a new supergraph applied by the gateway, **Then** the router serves it within its `poll_interval` plus 5 s without a restart.
- **Given** a valid administrator token, **When** `{ projects { name ownerRole { name } } }` is posted to `POST /graphql` on the gateway, **Then** the answer is 200 with both fields in `data` and no `errors`.
- **Given** the host and another compose service, **When** the router port is probed from each, **Then** it is unreachable (loopback only, not published).
- **Given** the change, **When** `make.validate_invariants` and `make.docs_check` run, **Then** both pass.

**Depends on:** 3.9, 4.2, 5.4

### Story 5.6: Scan the router image and add the router sidecar to the architecture model

As a security reviewer, I want the router image scanned and the router in the architecture model, so that it is held to the same bars as the service. Adds a step to `.github/workflows/security.yml` that pulls the pinned Hive Router image and runs `make image-scan IMAGE_TO_SCAN=<pinned image>`, and the container `federationRouter` (sidecar of the gateway) with its relationships to `workspace.dsl`. Covers: NFR-8, NFR-14.

**Acceptance Criteria:**
- **Given** the pinned router image, **When** `make.image_scan` runs with `IMAGE_TO_SCAN` set to it, **Then** it reports zero HIGH and CRITICAL findings; if a finding has no fixed version, the story stops and escalates the `.trivyignore` entry for the `approved-config-change` label instead of editing the protected file.
- **Given** the architecture model, **When** `make.validate_architecture_model` runs, **Then** it passes and the containers view shows gateway → router (loopback HTTP and supergraph file), router → control (IAM subgraph) and router → upstream services.
- **Given** the workflow change, **When** `make.validate_invariants` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 5.5

### Story 5.7: Gate the gateway's readiness on its router sidecar

As an operator, I want a pod whose router is not ready kept out of the load balancer, so that no federated request reaches a router that cannot serve it. When `GATEWAY_ROUTER_URL` is set, `/internal/ready` and `/internal/startup` on the probe listener also require the router's readiness endpoint (path from the spike, setting `GATEWAY_ROUTER_READY_PATH`) to answer 2xx over loopback within 500 ms, checked at most once per second; `/ping` (liveness) never depends on the router; the compose healthcheck of `iam-gateway` follows readiness. Covers: FR-32, NFR-19.

**Acceptance Criteria:**
- **Given** a ready gateway and a fake router whose readiness answers 503, **When** `/internal/ready` is called, **Then** it answers not ready; **and given** the router answers 200 again, **Then** readiness returns within 2 s.
- **Given** a router that does not answer within 500 ms, **When** readiness is checked, **Then** it answers not ready and the router is probed at most once per second whatever the probe rate.
- **Given** an unready router, **When** `GET /ping` is sent to the probe listener, **Then** it returns 200.
- **Given** `GATEWAY_ROUTER_URL` unset, **When** readiness is checked, **Then** it behaves as before this story.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 5.5

## Epic 6: End-to-end proof, load budget and documentation

### Story 6.1: Prove the federated endpoint end to end in the compose stack

As a maintainer, I want cucumber scenarios for issue criteria 3 to 8 against the real router, so that the federated flow is guarded. Adds `features/iam_gateway_federation.feature` (tag `@federation`) with HTTP steps against the compose stack (IAM API, gateway public listener, gateway `/metrics`, stub call counter), excluded from the in-process default run, and a CI job `federation-e2e-tests` that starts `app`, `iam-gateway`, `federation-router`, `federation-stub`, `valkey` and `loki` and runs `make e2e-tests` with `--tags @federation`. Covers: FR-8, FR-11, FR-12, FR-13, FR-14, FR-21.

**Acceptance Criteria:**
- **Given** a valid access token and the IAM and stub subgraphs registered and active, **When** `POST /graphql` on the public gateway listener selects `projects { name ownerRole { name } }`, **Then** the answer is 200 with both fields in `data` and no `errors` entry.
- **Given** no `Authorization` header, **When** `POST /graphql` is sent, **Then** the answer is 401 `application/problem+json` and the stub's `GET /calls` count is unchanged; **and given** a token whose session was revoked, **Then** the answer is 401 `application/problem+json`.
- **Given** a token that lacks `gql:stub:Project.name`, **When** the same query is sent, **Then** the answer is 403 `application/problem+json` with no data of that field.
- **Given** a stub SDL that does not compose with the active supergraph, **When** `POST /api/graphql-specs/{id}/permissions` activates it, **Then** the answer is 422 `application/problem+json` naming the composition error and the hash of `iam_gateway_supergraph_info` on the gateway's `/metrics` is unchanged.
- **Given** the stack running, **When** `GET /ping` is sent, **Then** it returns 200.
- **Given** the change, **When** `make.e2e_tests` runs with `--tags @federation` against the stack and the default suite runs without it, **Then** both pass.

**Depends on:** 3.7, 4.1, 5.7

### Story 6.2: Add the gateway-federation load scenario and budgets

As an operator, I want a k6 budget for the federated endpoint and the merged document, so that regressions are caught. Adds `tests/Load/scripts/gateway-federation.js` (gateway load helpers), `endpoints.gateway-federation` in `tests/Load/config.json.dist` (p99 150 / 250 / 1,000 / 1,500 ms at 20 / 200 / 400 / 400 rps; merged document 50 ms smoke), the scenario's env case in `tests/Load/execute-load-test.sh`, the seed in `scripts/ci/gateway-load-seed.sh` and the stack (router sidecar included) in `.github/workflows/load-tests.yml`, without changing existing thresholds or protected files. Covers: NFR-10, NFR-20.

**Acceptance Criteria:**
- **Given** the gateway load stack with the router sidecar and stub, **When** `make.smoke_load_tests` runs, **Then** the `gateway-federation` scenario meets its p99 budgets with `dropped_iterations == 0` and checks above 99 %, and the existing `gateway-proxy` scenario still meets its unchanged budgets.
- **Given** the scenario without `GATEWAY_URL` or `GATEWAY_ACCESS_TOKEN`, **When** it runs, **Then** it is skipped with exit 0 as the other gateway scenario is.
- **Given** the change, **When** the `AGENTS.md` target `lint-load-tests` and `make.validate_configuration` run, **Then** both pass and no protected pointer changed.

**Depends on:** 2.5, 5.5

### Story 6.3: Document the docs endpoints, the router sidecar and the federated route for operators

As an operator, I want the new settings, endpoints and failure modes documented, so that I can run them. Updates `docs/architecture.md` (request flow, listeners, router sidecar), `docs/operations.md` (docs hosts, prebuilt and precompressed merged document, supergraph file and its metrics, router sidecar and readiness gating, federated routes, 403/422/503 answers, metrics), `docs/load-testing.md` and `docs/environment.md`. Covers: FR-20, NFR-13.

**Acceptance Criteria:**
- **Given** the operator documentation, **When** it is read, **Then** it states `GATEWAY_DOCS_HOSTS`, `GATEWAY_SUPERGRAPH_FILE`, `GATEWAY_ROUTER_URL`, `GATEWAY_ROUTER_READY_PATH`, the router image pin and scan, the loopback-only sidecar and its readiness gating, the supergraph diagnostics (metric and log), the seed of the federated route and upstream, and every refusal of the new endpoints with its problem type.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 2.8, 5.6, 5.7

### Story 6.4: Document what service teams must expose and how they register it

As a Core, User or Notification team member, I want one guide, so that my service joins the merged document and the federated graph and performs well in it. Adds `docs/federation-for-service-teams.md` and its index entry: OpenAPI 3.1 JSON whose paths equal the gateway routes, upload and activation, the Federation v2 subgraph SDL within the supported subset, entity and key rules, `@shareable`, the routing URL registration, the composition errors and how to read the 422, REST-only services through a thin subgraph layer, the performance rules of owner decision D8, and the known limitations. Covers: FR-20.

**Acceptance Criteria:**
- **Given** the guide, **When** a service team follows it, **Then** it lists each request in order (upload OpenAPI, activate, create routes, upload SDL, register subgraph, activate SDL) with example bodies.
- **Given** the guide, **When** it is read, **Then** it lists the supported federation directives, every composition error code with its fix, and the authorization keys a federated field needs.
- **Given** the guide, **When** it is read, **Then** it states the performance rules: batched entity resolution (one data-source query per `_entities` call, DataLoader style), entity chains of at most two levels, `@key` on ids, persisted operations through trusted documents, and `trafficDistribution: PreferClose` on the subgraph's Kubernetes Service.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 2.5, 3.7

## Epic 7: Trusted documents

Let the frontend register its operations in IAM and send only their hashes, so that federated routes can run known operations only and every plan is computed ahead of time.

### Story 7.1: Model and store trusted documents

As an administrator, I want trusted documents stored with a verified hash, so that a hash always names exactly one document. Adds the domain aggregate `TrustedDocument` (value objects `DocumentHash`: 64 lowercase hexadecimal characters; `ClientName`: 1 to 64 characters of `[a-z0-9-]`; document text at most 64 KiB), the port `ContentHasher` with its sha256 adapter in infrastructure, the migration `iam_trusted_documents(hash PRIMARY KEY, client_name, document, created_by, created_at)` and the repository with unit-of-work support. Covers: FR-22, NFR-11.

**Acceptance Criteria:**
- **Given** a hash that is not 64 lowercase hexadecimal characters, a client name outside the pattern, or a document above 64 KiB, **When** a trusted document is created, **Then** it is refused with a validation error naming the field.
- **Given** a document and a hash that is not its sha256, **When** it is created, **Then** it is refused as `hash_mismatch`.
- **Given** a trusted document saved and read back, **When** the repository is queried, **Then** it returns the hash, client name, document, creator and timestamp; **and given** a second save of the same hash and document, **Then** it is a no-op.
- **Given** a unit-of-work change that rolls back, **When** it carried a trusted document, **Then** no row exists.
- **Given** the change, **When** `make.setup_test_db`, `make.integration_tests`, `make.sqlx_prepare` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 1.2

### Story 7.2: Register, list and remove trusted documents through REST and GraphQL

As a frontend developer, I want to register my operations through the IAM admin API, so that the gateway accepts them by hash. Adds `PUT /api/trusted-documents/{hash}` (`document`, `clientName`), `GET /api/trusted-documents` (paginated), `DELETE /api/trusted-documents/{hash}`, the GraphQL twins `registerTrustedDocument`, `trustedDocuments` and `removeTrustedDocument` (ADR 0021), grant keys and access-guard rows `iam:trusted-document:read` and `iam:trusted-document:write`, audit records, the limit of 10,000 registered documents and regenerated contract snapshots. Covers: FR-22, NFR-9, NFR-11.

**Acceptance Criteria:**
- **Given** an administrator token, **When** `PUT /api/trusted-documents/{hash}` is sent with an executable document whose sha256 is `{hash}`, **Then** the answer is 201 (200 when already registered) and the GraphQL mutation returns an equal answer; an audit record names the hash.
- **Given** a document that is not an executable GraphQL document or exceeds the decision limits (64 KiB, depth 15, 500 coordinates), **When** it is registered, **Then** the answer is 422 `/problems/validation-failed` naming `document`; **and given** 10,000 registered documents, **Then** a new one answers 409 problem+json.
- **Given** a token without `iam:trusted-document:write`, **When** `PUT` or `DELETE` is sent, **Then** the answer is 403 problem+json; **and given** no token, **Then** 401; **and given** a token with `iam:trusted-document:read`, **Then** `GET` lists the documents.
- **Given** the contract change, **When** `make.generate_openapi_spec`, `make.generate_graphql_spec`, `make.validate_contract_snapshots`, `make.openapi_diff` and `make.graphql_diff` run, **Then** the snapshots are regenerated and no breaking change is reported.
- **Given** the change, **When** `make.integration_tests`, `make.e2e_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 7.1

### Story 7.3: Publish trusted documents in the policy state

As a gateway operator, I want each gateway's snapshot to hold the trusted documents, so that a hash is resolved without a database read. Adds the state kind `trusted-document/{hash}` (one record per document, tombstone on removal), writes it in the registration and removal transaction, decodes it in the snapshot builder and covers it in the derived-state check. Covers: FR-23, NFR-6, NFR-11.

**Acceptance Criteria:**
- **Given** a registration, **When** it commits, **Then** the outbox holds a `trusted-document/{hash}` record in the same policy version; **and given** a removal, **Then** the record becomes a tombstone.
- **Given** state rows in the database, **When** the gateway snapshot is rebuilt, **Then** it resolves each hash to its document; **and given** a record whose document does not hash to its key, **Then** the snapshot is withdrawn.
- **Given** 10,000 documents of 64 KiB, **When** the snapshot is rebuilt, **Then** it holds all of them and the rebuild stays within the existing bootstrap budget measured by the integration test.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.sqlx_prepare` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 7.2

### Story 7.4: Add the trustedDocumentsOnly flag to federated routes

As an administrator, I want a federated route that accepts only registered operations, so that arbitrary documents never reach the router. Adds the route flag `trustedDocumentsOnly` (requires `federated`), the migration `iam_routes.trusted_documents_only`, the route REST and GraphQL DTOs, `RouteState` (default false for existing records) and regenerated contract snapshots. Covers: FR-24, NFR-9.

**Acceptance Criteria:**
- **Given** a route draft with `trustedDocumentsOnly: true` and `federated: false`, **When** it is created, **Then** the answer is 422 problem+json naming the field.
- **Given** a valid trusted-only federated route, **When** it is created and read back through REST and GraphQL, **Then** both answers carry `trustedDocumentsOnly: true`, and the state record carries the flag.
- **Given** a state record written before this change, **When** the snapshot decodes it, **Then** the route accepts inline documents.
- **Given** the contract change, **When** `make.sqlx_prepare`, `make.validate_contract_snapshots`, `make.openapi_diff`, `make.graphql_diff` and `make.tests_with_coverage` run, **Then** they pass with no breaking change.

**Depends on:** 5.1

### Story 7.5: Accept persisted-query hashes on federated routes

As a frontend developer, I want to send `{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"…"}}}` instead of the document, so that requests are small and only known operations run. The envelope check of `pipeline/graphql.rs` accepts the persisted-query extension on federated routes only (per-service GraphQL routes keep refusing it); the pipeline resolves the hash from the snapshot, authorizes the registered document and forwards a body whose `query` is the document, without the extension. Adds the problems `/problems/persisted_query_not_found` (400) and `/problems/trusted_document_required` (403). Covers: FR-23, FR-24, NFR-6.

**Acceptance Criteria:**
- **Given** a registered hash and a federated route, **When** `POST /graphql` carries only the persisted-query extension and variables, **Then** the registered document is authorized and the fake router receives a body whose `query` is the document and which has no `persistedQuery` extension.
- **Given** an unknown hash, **When** it is sent, **Then** the answer is 400 `application/problem+json` `/problems/persisted_query_not_found` and the router receives no request.
- **Given** a route with `trustedDocumentsOnly`, **When** a request carries an inline `query`, **Then** the answer is 403 `/problems/trusted_document_required` and the router receives no request.
- **Given** a request carrying both a known hash and a `query` that differs from the registered document, **When** it is sent, **Then** the answer is 400 `/problems/malformed_graphql_request`; **and given** a per-service GraphQL route, **Then** a persisted-query extension is refused as before.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 5.4, 7.3, 7.4

### Story 7.6: Prove trusted documents end to end

As a maintainer, I want cucumber scenarios for trusted documents against the real router, so that the flow is guarded. Extends `features/iam_gateway_federation.feature` (`@federation`). Covers: FR-22, FR-23, FR-24.

**Acceptance Criteria:**
- **Given** the federated query registered through `PUT /api/trusted-documents/{hash}`, **When** `POST /graphql` sends only its hash, **Then** the answer is 200 with the same `data` as the inline query.
- **Given** an unregistered hash, **When** it is sent, **Then** the answer is 400 `application/problem+json` and the stub's `GET /calls` count is unchanged.
- **Given** a trusted-only federated route, **When** an inline query is sent, **Then** the answer is 403 `application/problem+json`.
- **Given** the change, **When** `make.e2e_tests` runs with `--tags @federation`, **Then** it passes.

**Depends on:** 6.1, 7.5

## Epic 8: Federated fast path: plan cache, router bypass and edge compression

Do the per-operation work once per operation and supergraph, skip the router when one subgraph answers alone, and compress once at the edge.

### Story 8.1: Cache federated authorization plans per operation and supergraph

As the gateway, I want the required key set of a federated operation computed once, so that a request only checks the subject's grants. Adds `FederatedAuthorizationPlan` in `iam-application` (required keys, IAM root fields, owner set per coordinate; `@include` and `@skip` counted conservatively so a plan does not depend on variables) and a bounded moka cache in `crates/service` `bootstrap/gateway/federated_plan_cache.rs` keyed by the operation hash (sha256 of the document and the selected operation name) and the supergraph hash, with the setting `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` (default 10,000) and hit, miss and eviction metrics. Covers: FR-25, NFR-18.

**Acceptance Criteria:**
- **Given** the same federated operation sent twice by two subjects, **When** both are authorized, **Then** the document is parsed and the plan computed once, and each decision checks only that subject's grants (one allowed, one denied by its grants).
- **Given** a new supergraph hash, **When** the same operation is sent, **Then** a new plan is computed and the old entry is no longer used.
- **Given** two operations differing only in variables used by `@skip`, **When** they are authorized, **Then** they share one plan that requires the keys of every field.
- **Given** a cache at its capacity, **When** further operations arrive, **Then** the entry count stays at the capacity and the eviction metric increases.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 5.4

### Story 8.2: Precompute the plans of trusted documents

As a frontend developer, I want the first request of a registered operation to be as fast as the second, so that latency is predictable. When an applied snapshot changes the supergraph hash or the set of trusted documents, a background task off the request path computes the plan of every trusted document (up to the cache capacity, the remainder logged) and inserts it into the plan cache. Covers: FR-23, FR-25, NFR-18.

**Acceptance Criteria:**
- **Given** registered documents and an applied snapshot with a new supergraph, **When** the first request for a document's hash arrives, **Then** the plan cache answers a hit and no parse happens on the request path.
- **Given** a snapshot that changes neither the supergraph nor the documents, **When** it is applied, **Then** no plan is recomputed.
- **Given** more trusted documents than the cache capacity, **When** plans are precomputed, **Then** at most the capacity is inserted and one log entry names the number skipped.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 7.5, 8.1

### Story 8.3: Bind a subgraph registration to a gateway upstream

As an administrator, I want to tell the gateway which of its upstreams serves a subgraph, so that the gateway can call it directly. Adds the optional `upstreamId` and `path` (absolute, default `/graphql`) to `SubgraphRegistration`, the migration of `iam_subgraphs`, the REST and GraphQL fields and regenerated contract snapshots. Covers: FR-26, NFR-9.

**Acceptance Criteria:**
- **Given** a registration with an `upstreamId` that does not exist or a `path` that is not absolute, **When** it is saved, **Then** the answer is 422 problem+json naming the field.
- **Given** a registration with a valid binding, **When** it is read back through REST and GraphQL, **Then** both answers carry `upstreamId` and `path`; **and given** a registration without one, **Then** both are null.
- **Given** the contract change, **When** `make.sqlx_prepare`, `make.validate_contract_snapshots`, `make.openapi_diff`, `make.graphql_diff` and `make.tests_with_coverage` run, **Then** they pass with no breaking change.

**Depends on:** 3.7

### Story 8.4: Publish the subgraph bindings with the supergraph

As the gateway, I want each subgraph's binding in my snapshot, so that a bypass target resolves without a database read. The supergraph manifest of Story 3.8 carries, per graph name, the bound upstream and path; the snapshot exposes them. Covers: FR-26, NFR-6.

**Acceptance Criteria:**
- **Given** a registration change that sets a binding, **When** it commits, **Then** the supergraph manifest of that policy version carries the binding of that graph.
- **Given** state rows in the database, **When** the snapshot is rebuilt, **Then** it resolves graph `STUB` to its upstream and path, and an unbound graph to none.
- **Given** a state record written before this change, **When** the snapshot decodes it, **Then** every graph is unbound.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.sqlx_prepare` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 3.8, 8.3

### Story 8.5: Decide router bypass in the federated plan

As the gateway, I want to know per operation whether one subgraph can answer it alone, so that such operations skip the router. The plan of Story 8.1 gains a bypass target: set when every selected coordinate (root and nested, `__typename` excepted) has exactly one owner, all the same, that owner has a binding, no entity resolution (`_entities`) is needed and the operation is neither introspection nor a subscription. Covers: FR-26.

**Acceptance Criteria:**
- **Given** `{ projects { id name } }` with every field owned only by `stub` and `stub` bound, **When** the plan is computed, **Then** its bypass target is `stub` with its upstream and path.
- **Given** `{ projects { name ownerRole { name } } }`, **When** the plan is computed, **Then** there is no bypass target (`Role.name` is owned by `iam`).
- **Given** a field owned by two subgraphs, an unbound owner, an introspection query or a subscription, **When** the plan is computed, **Then** there is no bypass target.
- **Given** the change, **When** `make.unit_tests`, `make.lint_code` and `make.complexity` run, **Then** they pass.

**Depends on:** 8.1, 8.4

### Story 8.6: Forward bypassed operations directly to the owning subgraph

As a frontend developer, I want single-subgraph operations answered without the router hop, so that they are faster and use less memory. When the plan has a bypass target and the setting `GATEWAY_FEDERATION_BYPASS` is enabled (default), the pipeline forwards the authorized operation to the bound upstream at its path with the headers the router would propagate (`authorization` only when that upstream has `forwardCredentials`, `x-request-id`, `x-iam-*`) and passes the response through; the metric `iam_gateway_federated_requests_total{path="router|bypass"}` counts both paths. Covers: FR-26, NFR-6, NFR-7.

**Acceptance Criteria:**
- **Given** a bypassable operation, **When** it is sent, **Then** the fake subgraph upstream receives it with the propagated headers, the fake router receives nothing, and the client receives the subgraph's status and body unchanged.
- **Given** `GATEWAY_FEDERATION_BYPASS=false`, **When** the same operation is sent, **Then** it goes to the router.
- **Given** a bypassable operation that the subject may not run, **When** it is sent, **Then** the answer is 403 and neither upstream is called.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 8.5

### Story 8.7: Prove router bypass equivalence end to end

As a maintainer, I want the bypassed answer proven equal to the router's answer, so that the optimisation never changes semantics. Extends `features/iam_gateway_federation.feature` (`@federation`) with a stub-only query and a stub query that returns a GraphQL error, each sent with bypass enabled and disabled (a second gateway configuration in the CI job). Covers: FR-26.

**Acceptance Criteria:**
- **Given** a stub-only query, **When** it is sent with bypass enabled and disabled, **Then** both answers have the same status, `data` and `errors`, and the gateway's `path` metric shows one bypass and one router request.
- **Given** a stub query whose resolver returns a GraphQL error, **When** it is sent both ways, **Then** the `errors` entries have the same `message`, `path` and `extensions.code`.
- **Given** the change, **When** `make.e2e_tests` runs with `--tags @federation`, **Then** it passes.

**Depends on:** 6.1, 8.6

### Story 8.8: Compress federated responses once at the edge

As a frontend developer, I want large federated responses compressed, so that they transfer fast, while the router spends no CPU on compression. On federated routes the gateway sends `Accept-Encoding: identity` to the router and to bypassed subgraphs and compresses responses of at least `GATEWAY_COMPRESSION_MIN_BYTES` (default 1,024) with zstd, br or gzip chosen by the client's `Accept-Encoding`, adding `Content-Encoding` and `Vary: Accept-Encoding` (`tower-http` compression features in `crates/service`); streams, SSE, WebSockets and non-federated routes are unchanged. Covers: FR-30, NFR-20.

**Acceptance Criteria:**
- **Given** a federated response of 10 KiB and `Accept-Encoding: zstd, br, gzip`, **When** it is returned, **Then** it carries `Content-Encoding: zstd` and `Vary: Accept-Encoding` and decodes to the router's body; **and given** `Accept-Encoding: gzip`, **Then** gzip.
- **Given** a federated response below the threshold or no acceptable encoding, **When** it is returned, **Then** it is uncompressed.
- **Given** a federated request with `Accept-Encoding: br`, **When** it is forwarded, **Then** the router receives `Accept-Encoding: identity`.
- **Given** a non-federated route or an event stream, **When** a response is returned, **Then** it is relayed as before without compression.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage`, `make.check_security` and `make.docs_check` run, **Then** they pass.

**Depends on:** 5.4

## Epic 9: Router sidecar in Kubernetes, transport and pod sizing

Deploy the router beside every gateway pod in the cluster, make the hops between them cheap and size the pod from measurements.

### Story 9.1: Run Hive Router as a native sidecar of the gateway Deployment

As an operator, I want every gateway pod in the cluster to carry its own loopback router fed by the gateway's supergraph file, so that the cluster matches the compose design. Updates `deploy/kubernetes/gateway-deployment.yaml`: the router as an init container with `restartPolicy: Always` (the image built from `deploy/federation-router/Dockerfile`, tagged with the release version like the service image and pinned to the digest that the publication reports, configuration from the new `deploy/kubernetes/configmap-federation-router.yaml`, listening on `127.0.0.1`, no kubelet probes of its own because the kubelet probes the pod IP, which a loopback listener never answers: router readiness gates the pod through the gateway's startup and readiness probes (Story 5.7) and `restartPolicy: Always` restarts an exited router, read-only root file system, all capabilities dropped, provisional requests and limits of 128 and 256 MiB), an `emptyDir` volume `supergraph` (`sizeLimit` 32Mi) mounted read-write by the gateway and read-only by the router, `GATEWAY_SUPERGRAPH_FILE` and `GATEWAY_ROUTER_URL` on the gateway container, and the egress the router needs in `networkpolicies*.yaml`; no Service exposes the router. Covers: FR-31, FR-32, NFR-7, NFR-15, NFR-16.

**Acceptance Criteria:**
- **Given** the updated manifests, **When** a reviewer reads them, **Then** the router is an init container with `restartPolicy: Always`, its image is the release-tagged build of `deploy/federation-router/Dockerfile` (the upstream image inside it pinned by tag and digest, the published image pinned to its digest at release like the service image), it listens on loopback, has no kubelet probes and the gateway's startup and readiness probes require the router's readiness, it has its resources, and no Service or Service port selects it.
- **Given** the gateway pods' NetworkPolicies, **When** they are read, **Then** egress allows the IAM control Service and the subgraph namespaces on their ports, and no new ingress is opened.
- **Given** the docs, **When** `docs/operations.md` is read, **Then** it states the minimum Kubernetes version for native sidecars and that the sidecar's readiness counts toward the pod's `Ready` condition (or, if the spike shows otherwise, that the gateway readiness of Story 5.7 is the only gate).
- **Given** the change, **When** `make.validate_invariants`, `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** they pass.

**Depends on:** 5.7

### Story 9.2: Connect the gateway to its router over a Unix domain socket or pooled loopback connections

As an operator, I want the gateway-to-router hop as cheap as possible, so that the router adds little latency. If the spike recorded Unix domain socket support in Hive Router, `GATEWAY_ROUTER_URL` accepts `unix:<path>` (a hyper-util connector over `tokio::net::UnixStream`, the socket on a shared `emptyDir` in Kubernetes and a named volume in compose); otherwise the loopback HTTP pool gets the settings `GATEWAY_ROUTER_POOL_IDLE` and `GATEWAY_ROUTER_PROTOCOL` (`http1` or `h2c`). The chosen transport is set in compose and in the manifests, and the measured difference is recorded in `docs/operations.md`. Covers: FR-28, NFR-17.

**Acceptance Criteria:**
- **Given** the transport the spike supports, **When** 100 federated requests are sent to a fake router over it, **Then** every answer equals the answer over plain loopback HTTP and the router side accepts no more connections than the configured pool size.
- **Given** a `unix:` URL whose socket is missing, **When** a federated request is sent, **Then** the answer is 502 `application/problem+json` and readiness reports not ready; **and given** a TCP URL whose host is not loopback, **Then** the gateway refuses to start.
- **Given** the measurement, **When** `docs/operations.md` is read, **Then** it records p50 and p99 of the router hop for each transport tried and the chosen one.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage` and `make.docs_check` run, **Then** they pass.

**Depends on:** 9.1

### Story 9.3: Pool router-to-subgraph connections and keep subgraph traffic in the zone

As an operator, I want the router's calls to subgraphs reused and kept in the pod's zone, so that cross-zone latency and cost stay low. Sets the router's connection pool, keep-alive, HTTP/2 (where a subgraph supports it) and timeouts in the router configuration of compose and Kubernetes, adds `trafficDistribution: PreferClose` to `deploy/kubernetes/service-iam-control.yaml` (IAM's subgraph) and documents the same setting for subgraph Services in `docs/federation-for-service-teams.md` and `docs/operations.md`. Covers: FR-29.

**Acceptance Criteria:**
- **Given** the router configuration, **When** it is read, **Then** it sets the pool, keep-alive and timeout values recorded by the spike, and HTTP/2 only for subgraphs that declare it.
- **Given** `service-iam-control.yaml`, **When** it is read, **Then** it carries `trafficDistribution: PreferClose`, and the docs state the minimum Kubernetes version for it.
- **Given** the compose stack, **When** the `@federation` scenarios run, **Then** they pass with the new router configuration.
- **Given** the change, **When** `make.e2e_tests` (`--tags @federation`), `make.validate_invariants` and `make.docs_check` run, **Then** they pass.

**Depends on:** 9.1

### Story 9.4: Measure the router hop, bypass and pod memory under load

As an operator, I want the router's added latency and the pod's memory measured, so that the budgets of owner decision C rest on data. Extends `tests/Load/scripts/gateway-federation.js` with variants (the federated query through the router, a stub-only query with bypass enabled and disabled, a trusted document), samples the memory of the gateway and router containers during the smoke run, and records the results and the confirmed budgets (router hop p99, router and gateway memory) in `docs/operations.md`, without changing existing thresholds or protected files. Covers: NFR-10, NFR-16, NFR-17, NFR-20.

**Acceptance Criteria:**
- **Given** the load stack, **When** `make.smoke_load_tests` runs, **Then** each variant reports p50 and p99, and the p99 difference between the router and bypass variants of the same query is at most the router-hop budget (5 ms, or the tighter value the spike measured).
- **Given** the smoke run, **When** memory is sampled, **Then** the router container's peak RSS stays under its memory request and the gateway's peak is recorded next to the owner's target.
- **Given** the change, **When** the `AGENTS.md` target `lint-load-tests` and `make.validate_configuration` run, **Then** both pass and no protected pointer changed.

**Depends on:** 6.2, 7.5, 8.6, 8.8, 9.2

### Story 9.5: Size the gateway pod and its router sidecar

As an operator, I want the pod's resources and worker counts set from measurements, so that pods scale horizontally without waste. Updates `deploy/kubernetes/gateway-deployment.yaml` (router requests and limits from Story 9.4, router worker setting equal to its CPU allocation, `TOKIO_WORKER_THREADS` equal to the gateway's CPU allocation), `hpa-iam-gateway.yaml` (CPU target that accounts for the sidecar's request), keeps the PodDisruptionBudget and the zone topology spread, and updates the sizing table in `docs/operations.md`. By the owner's decisions of 2026-12-04 the story lowers the gateway's memory request and limit from 2 GiB to the measured need at the documented policy size (1 million users) plus headroom, and adds CPU limits to both containers with the worker counts matched to them; ADR 0031 and NFR-38 of the IAM plan are amended in the same story with a superseding note. Covers: FR-33, NFR-15, NFR-16.

**Acceptance Criteria:**
- **Given** the manifests, **When** they are read, **Then** the router's requests and limits equal the measured values rounded up with headroom (target about 128 and 256 MiB), its worker setting equals its CPU allocation, and `TOKIO_WORKER_THREADS` equals the gateway's CPU allocation.
- **Given** the HPA, PDB and topology spread, **When** they are read, **Then** the HPA scales on CPU including the sidecar's request, the PDB keeps `maxUnavailable: 1` and the spread keeps zones as the topology key.
- **Given** the measured gateway memory at the documented policy size, **When** the manifests are read, **Then** the gateway's memory request and limit equal that measurement plus the stated headroom (below 2 GiB), both containers carry CPU requests and limits, `TOKIO_WORKER_THREADS` and the router workers equal their CPU limits, and `docs/operations.md`, ADR 0031 and the IAM sizing note record the change and the measurement.
- **Given** the change, **When** `make.validate_invariants`, `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** they pass.

**Depends on:** 9.3, 9.4

## Epic 10: Release readiness

### Story 10.1: Run the final QA and record the baseline

As a maintainer, I want the whole verification list green and the measured baseline recorded, so that the pull request is ready for review. Replaces Story 6.5 of the first plan. Runs every target of the `AGENTS.md` verification list, records the measured p99 of the new scenarios in `docs/operations.md` (budgets may only be tightened), and checks every issue criterion and every owner decision of 2026-12-04 against its evidence. Covers: NFR-1 to NFR-20, FR-21.

**Acceptance Criteria:**
- **Given** the branch, **When** the verification list of `AGENTS.md` runs in order, **Then** every target passes, including `make.tests_with_coverage` at 100 %, `make.mutation_tests_diff` with zero survivors, `make.image_scan` for the service and router images and `make.smoke_load_tests`.
- **Given** the eight issue criteria and owner decisions A to E, **When** each is checked against its scenario, test or document, **Then** each has passing evidence named in the pull request description.
- **Given** the running stack, **When** `GET /ping` is sent, **Then** it returns 200.

**Depends on:** 2.7, 6.3, 6.4, 7.6, 8.2, 8.7, 9.5
