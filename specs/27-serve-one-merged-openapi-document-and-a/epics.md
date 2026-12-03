# Epics and Stories: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `create-epics-stories`. Inputs: `prd.md`, `architecture.md`. Every story keeps the repository bars (NFR-1 to NFR-5: `make.tests_with_coverage` at 100 %, `make.mutation_tests_diff` with zero survivors, `make.lint_code`, `make.architecture`, `make.complexity`) in addition to the gates it names. Stories are sized for one implementer session and about 20 new mutants or fewer where the work allows.

## Epic 1: Decisions and verification of the federation tooling

Record the two architecture decisions and verify the third-party behaviour they rely on before any federation code is written.

### Story 1.1: Spike the federation router and async-graphql federation export

As a maintainer, I want the router behaviour and the async-graphql Federation v2 export verified, so that ADR 0034 and the federation stories rest on checked facts. The story writes `docs/spikes/27-federation-router.md` only (no production code): the pinned Hive Gateway release and digest, its licence as published in the image metadata, the command line that polls a supergraph from an HTTP URL, the header propagation configuration, the behaviour without a supergraph at start, the acceptance of a hand-written `join` v0.3 supergraph with two subgraphs and an entity, and the SDL that async-graphql 7.2.1 exports with `enable_federation()` for an entity with `@key(fields: "id")` and `resolvable: false`. Covers: FR-9, FR-18, NFR-8, NFR-12.

**Acceptance Criteria:**
- **Given** the spike note, **When** a reviewer reads it, **Then** it names the router image as `<image>:<version>@sha256:<digest>`, its licence identifier and the source of each verified fact, and marks anything it could not verify as UNVERIFIED.
- **Given** a hand-written `join` v0.3 supergraph of two subgraphs with one entity, **When** the pinned router runs it against two throwaway subgraphs, **Then** the note records the query, the subgraph requests the router sent and the response with data from both.
- **Given** an async-graphql schema with `enable_federation()` and an entity, **When** its federation SDL is exported, **Then** the note records the exported `@link` line and directive forms, and whether `resolvable: false` is supported.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** none

### Story 1.2: Record ADR 0034 on the federation router, composition and authorization

As a security reviewer, I want the router choice, the composition and delivery of the supergraph and the authorization of federated requests recorded, so that implementers and service teams follow one decision. The story writes `docs/adr/0034-federation-router-composition-and-authorization-of-federated-requests.md` and its row in `docs/adr/README.md` (including the count sentence), from `research.md` sections 3 and 4 and the spike note. Covers: FR-19, NFR-12.

**Acceptance Criteria:**
- **Given** the ADR, **When** it is read, **Then** it compares Hive Gateway, Apollo Router, Cosmo Router and composition or planning in Rust, states the licence policy applied to container images, chooses Hive Gateway with Apollo Router as the fallback that needs an owner decision, and records the digest pin and the image scan.
- **Given** the ADR, **When** it is read, **Then** it states the supported Federation v2 subset, the composition triggers (activation, retirement, registration change), the 422 problem `/problems/supergraph-composition-failed`, the delivery through the policy state and `GET /internal/supergraph.graphql`, and the polling router.
- **Given** the ADR, **When** it is read, **Then** it states the front-door authorization rules (key of every owning subgraph, IAM root fields through the IAM access guard, introspection rule, whole-request 403, fail closed) and supersedes the "not federated" assumption of `specs/8-iam-scaffolding-and-spikes/research.md` for federated routes only.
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

### Story 2.5: Serve the merged document on the docs hosts of the public listener

As a frontend developer, I want `GET /api/docs/openapi.json` on the public gateway listener, so that I can fetch the current document. Adds `GATEWAY_DOCS_HOSTS` (config, `docs/environment.md` row), `bootstrap/gateway/docs.rs` (route-coverage predicate from the snapshot route table, moka single-flight cache keyed by host, documents digest and route-table version, sha256 `ETag`, `If-None-Match`, `HEAD`, 32 MiB cap) answered after the freshness check and the per-IP guard and before route lookup. Covers: FR-1, FR-2, FR-4, FR-15, NFR-6, NFR-11, NFR-13.

**Acceptance Criteria:**
- **Given** a docs host and two services with active documents and routes on it, **When** `GET /api/docs/openapi.json` is sent to the public listener, **Then** it returns 200 `application/json` with both services' paths and tags, a strong `ETag` and `Cache-Control: no-cache`.
- **Given** the same request with `If-None-Match` equal to the `ETag`, **When** it is sent, **Then** it returns 304 without a body; **and given** a new snapshot that retires one service, **When** the request is sent again, **Then** it returns 200 without that service's paths.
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

## Epic 3: Supergraph composition in IAM

Compose a Federation v2 supergraph from the registered subgraph SDLs, refuse what does not compose and publish the result to the gateways.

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

### Story 3.9: Serve the supergraph to the router on the gateway internal listener

As a router operator, I want to poll the supergraph from the gateway, so that the router is never ahead of the gateway's authorization. Adds `GET /internal/supergraph.graphql` on `GATEWAY_INTERNAL_LISTEN`. Covers: FR-10.

**Acceptance Criteria:**
- **Given** a snapshot with a supergraph, **When** `GET /internal/supergraph.graphql` is sent to the internal listener, **Then** it returns 200 `text/plain` with the SDL and an `ETag` equal to the supergraph hash, and 304 for a matching `If-None-Match`.
- **Given** a snapshot without a supergraph, or a stale snapshot, **When** the endpoint is called, **Then** it returns 503.
- **Given** the public listener, **When** `/internal/supergraph.graphql` is requested, **Then** it is not served by the gateway itself.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests` and `make.tests_with_coverage` run, **Then** they pass.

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

Route `POST /graphql` to the router with authentication, revocation, limits and federated authorization in front.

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

### Story 5.4: Route federated GraphQL requests through the pipeline

As a frontend developer, I want `POST /graphql` authenticated, limited and authorized by the gateway before it reaches the router, so that the security guarantees of the gateway hold. Wires federated routes in `pipeline.rs` to `FederatedRequestAuthorizer`, keys the document cache by supergraph hash and forwards to the route's upstream. Covers: FR-12, FR-13, FR-14, FR-15, NFR-6, NFR-7.

**Acceptance Criteria:**
- **Given** a federated route and no `Authorization` header, **When** `POST /graphql` is sent, **Then** the answer is 401 `application/problem+json` and the fake upstream receives no request.
- **Given** a token whose session was revoked in the snapshot, **When** `POST /graphql` is sent, **Then** the answer is 401 `application/problem+json`.
- **Given** a denied operation, **When** it is sent, **Then** the answer is 403 `application/problem+json` `/problems/permission_missing` and the upstream receives no request; **and given** an allowed one, **Then** the upstream receives the original body with the forwarded identity headers and `Authorization`.
- **Given** a snapshot without a supergraph, **When** a federated request is sent, **Then** the answer is 403 `unknown_service`; **and given** a stale snapshot, **Then** 503 `iam_stale`; rate limit and body limit answer 429 and 413 as on GraphQL routes.
- **Given** the change, **When** `make.unit_tests`, `make.integration_tests` and `make.tests_with_coverage` run, **Then** they pass.

**Depends on:** 5.1, 5.3

### Story 5.5: Run the federation router in the compose stack behind the gateway

As a maintainer, I want the router running locally behind the gateway, so that federated queries execute. Adds the compose service `federation-router` (Hive Gateway, `tag@sha256` from the spike, profile `gateway`, polling `http://iam-gateway:9090/internal/supergraph.graphql`, configuration in `deploy/federation-router/` propagating `authorization`, `x-request-id` and `x-iam-*`, no public port), the upstream mapping `federation-router` in `config/upstream/*.json`, the compose variables in `docs/environment.md`, and a seed of the upstream (`forwardCredentials`), the federated route `POST /graphql` and the subgraph registrations for the local stack. Covers: FR-11, FR-18, NFR-7, NFR-8, NFR-13.

**Acceptance Criteria:**
- **Given** the stack with the `gateway` profile and the seed applied, **When** the router starts, **Then** it loads the supergraph from the gateway and reports healthy within 30 s.
- **Given** a valid administrator token, **When** `{ projects { name ownerRole { name } } }` is posted to `POST /graphql` on the gateway, **Then** the answer is 200 with both fields in `data` and no `errors`.
- **Given** the host network, **When** the router port is probed from outside the compose network, **Then** it is not published.
- **Given** the change, **When** `make.validate_invariants` and `make.docs_check` run, **Then** both pass.

**Depends on:** 3.9, 4.2, 5.4

### Story 5.6: Scan the router image and add it to the architecture model

As a security reviewer, I want the router image scanned and the router in the architecture model, so that it is held to the same bars as the service. Adds a step to `.github/workflows/security.yml` that pulls the pinned router image and runs `make image-scan IMAGE_TO_SCAN=<pinned image>`, and the container `federationRouter` with its relationships to `workspace.dsl`. Covers: NFR-8, NFR-14.

**Acceptance Criteria:**
- **Given** the pinned router image, **When** `make.image_scan` runs with `IMAGE_TO_SCAN` set to it, **Then** it reports zero HIGH and CRITICAL findings; if a finding has no fixed version, the story stops and escalates the `.trivyignore` entry for the `approved-config-change` label instead of editing the protected file.
- **Given** the architecture model, **When** `make.validate_architecture_model` runs, **Then** it passes and the containers view shows gateway → router → control and router → upstream services.
- **Given** the workflow change, **When** `make.validate_invariants` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 5.5

## Epic 6: End-to-end proof, load budget, documentation and QA

### Story 6.1: Prove the federated endpoint end to end in the compose stack

As a maintainer, I want cucumber scenarios for issue criteria 3 to 8 against the real router, so that the federated flow is guarded. Adds `features/iam_gateway_federation.feature` (tag `@federation`) with HTTP steps against the compose stack (IAM API, gateway public listener, stub call counter), excluded from the in-process default run, and a CI job `federation-e2e-tests` that starts `app`, `iam-gateway`, `federation-router`, `federation-stub`, `valkey` and `loki` and runs `make e2e-tests` with `--tags @federation`. Covers: FR-8, FR-11, FR-12, FR-13, FR-14, FR-21.

**Acceptance Criteria:**
- **Given** a valid access token and the IAM and stub subgraphs registered and active, **When** `POST /graphql` on the public gateway listener selects `projects { name ownerRole { name } }`, **Then** the answer is 200 with both fields in `data` and no `errors` entry.
- **Given** no `Authorization` header, **When** `POST /graphql` is sent, **Then** the answer is 401 `application/problem+json` and the stub's `GET /calls` count is unchanged; **and given** a token whose session was revoked, **Then** the answer is 401 `application/problem+json`.
- **Given** a token that lacks `gql:stub:Project.name`, **When** the same query is sent, **Then** the answer is 403 `application/problem+json` with no data of that field.
- **Given** a stub SDL that does not compose with the active supergraph, **When** `POST /api/graphql-specs/{id}/permissions` activates it, **Then** the answer is 422 `application/problem+json` naming the composition error and `GET /internal/supergraph.graphql` returns the unchanged `ETag`.
- **Given** the stack running, **When** `GET /ping` is sent, **Then** it returns 200.
- **Given** the change, **When** `make.e2e_tests` runs with `--tags @federation` against the stack and the default suite runs without it, **Then** both pass.

**Depends on:** 3.7, 4.1, 5.5

### Story 6.2: Add the gateway-federation load scenario and budgets

As an operator, I want a k6 budget for the federated endpoint and the merged document, so that regressions are caught. Adds `tests/Load/scripts/gateway-federation.js` (gateway load helpers), `endpoints.gateway-federation` in `tests/Load/config.json.dist` (p99 150 / 250 / 1,000 / 1,500 ms at 20 / 200 / 400 / 400 rps; merged document 50 ms smoke), the scenario's env case in `tests/Load/execute-load-test.sh`, the seed in `scripts/ci/gateway-load-seed.sh` and the stack in `.github/workflows/load-tests.yml`, without changing existing thresholds or protected files. Covers: NFR-10.

**Acceptance Criteria:**
- **Given** the gateway load stack with the router and stub, **When** `make.smoke_load_tests` runs, **Then** the `gateway-federation` scenario meets its p99 budgets with `dropped_iterations == 0` and checks above 99 %.
- **Given** the scenario without `GATEWAY_URL` or `GATEWAY_ACCESS_TOKEN`, **When** it runs, **Then** it is skipped with exit 0 as the other gateway scenario is.
- **Given** the change, **When** the `AGENTS.md` target `lint-load-tests` and `make.validate_configuration` run, **Then** both pass and no protected pointer changed.

**Depends on:** 2.5, 5.5

### Story 6.3: Document the docs endpoints, the router and the federated route for operators

As an operator, I want the new settings, endpoints and failure modes documented, so that I can run them. Updates `docs/architecture.md` (request flow, listeners), `docs/operations.md` (docs hosts, merged document, supergraph endpoint, router deployment contract and polling, federated routes, 403/422/503 answers, metrics), `docs/load-testing.md` and `docs/environment.md`. Covers: FR-20, NFR-13.

**Acceptance Criteria:**
- **Given** the operator documentation, **When** it is read, **Then** it states `GATEWAY_DOCS_HOSTS`, the internal supergraph endpoint, the router image pin and scan, the seed of the federated route and upstream, and every refusal of the new endpoints with its problem type.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 2.6, 5.6

### Story 6.4: Document what service teams must expose and how they register it

As a Core, User or Notification team member, I want one guide, so that my service joins the merged document and the federated graph. Adds `docs/federation-for-service-teams.md` and its index entry: OpenAPI 3.1 JSON whose paths equal the gateway routes, upload and activation, the Federation v2 subgraph SDL within the supported subset, entity and key rules, `@shareable`, the routing URL registration, the composition errors and how to read the 422, REST-only services through a thin subgraph layer, and the known limitations. Covers: FR-20.

**Acceptance Criteria:**
- **Given** the guide, **When** a service team follows it, **Then** it lists each request in order (upload OpenAPI, activate, create routes, upload SDL, register subgraph, activate SDL) with example bodies.
- **Given** the guide, **When** it is read, **Then** it lists the supported federation directives, every composition error code with its fix, and the authorization keys a federated field needs.
- **Given** the docs change, **When** `make.docs_check` and the `AGENTS.md` target `lint-repo` run, **Then** both pass.

**Depends on:** 2.5, 3.7

### Story 6.5: Run the final QA and record the baseline

As a maintainer, I want the whole verification list green and the measured baseline recorded, so that the pull request is ready for review. Runs every target of the `AGENTS.md` verification list, records the measured p99 of the new scenario in `docs/operations.md` (budgets may only be tightened), and checks every issue criterion against its evidence. Covers: NFR-1 to NFR-14, FR-21.

**Acceptance Criteria:**
- **Given** the branch, **When** the verification list of `AGENTS.md` runs in order, **Then** every target passes, including `make.tests_with_coverage` at 100 %, `make.mutation_tests_diff` with zero survivors, `make.image_scan` and `make.smoke_load_tests`.
- **Given** the eight issue criteria, **When** each is checked against its scenario, **Then** each has a passing scenario or test named in the pull request description.
- **Given** the running stack, **When** `GET /ping` is sent, **Then** it returns 200.

**Depends on:** 2.7, 6.1, 6.2, 6.3, 6.4
