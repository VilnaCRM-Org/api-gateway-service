# Architecture: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `create-architecture`. Inputs: `prd.md`, `research.md`. ADRs written by the stories: `docs/adr/0033-merged-openapi-document-served-by-the-gateway.md` (Story 1.3) and `docs/adr/0034-federation-router-composition-and-authorization-of-federated-requests.md` (Story 1.2).

## Tech Stack

- Rust toolchain 1.99.1, edition 2024
- Crates: axum, tokio, serde, serde_json, async-graphql 7.2.1 (parser, federation support), utoipa, utoipa-axum, utoipa-swagger-ui, sqlx with the postgres feature, krafka, arc-swap, moka, sha2, matchit, tower, tower-http, hyper, tracing, thiserror, uuid, cucumber, rstest, proptest

## Constraints

(a) Commit convention: commit each story with the hooks active as `<type>(#27): story N.M <title>` (type one of feat, fix, refactor, build, chore, ci, docs, style, perf, test). Stay on the branch the plugin checked out (`feat/27-serve-one-merged-openapi-document-and-a`) and never commit on `main`; never push, the plugin command pushes; never bypass a hook.

(b) Story dispatch: a story whose `Depends on:` stories are done is independent.
When the rust-backend-sdlc:rust-implementer agent is available, independent stories may run as parallel subagents under the DB rule; otherwise implement stories sequentially under the same DB rule.
DB rule: parallel agents run only the DB-free targets `make.format` (make format), `make.lint_code` (make lint-code), `make.unit_tests` (make unit-tests), `make.architecture` (make architecture) and `make.complexity` (make complexity); one serialized verify step at a time runs the DB-backed targets `make.setup_test_db` (make setup-test-db), `make.integration_tests` (make integration-tests), `make.tests_with_coverage` (make tests-with-coverage), `make.e2e_tests` (make e2e-tests) and `make.sqlx_prepare` (make sqlx-prepare). A target that reads not available is skipped and reported.

- No `#[allow]`; `#[expect]` only with a reason; 100 % line and function coverage; zero surviving mutants; no coverage or mutant exclusion.
- Never edit a file listed in `protected-config.toml` (`architecture.toml`, `deny.toml`, `make/gates.mk`, `make/tool-versions.mk`, `.trivyignore`, `tests/Load/utils/thresholdsBuilder.js`, the health p99 pointers); escalate a needed change for the `approved-config-change` label.
- No new external crate in a layer: application JSON uses `async_graphql::Value` through `axum::Json`; hashing stays in infrastructure or `crates/service`; GraphQL parsing stays in application.
- Never edit an applied migration; add one; refresh query metadata with `make.sqlx_prepare` in the story that adds a query.
- Regenerate contract snapshots in the story that changes a route or the schema; never edit them by hand.
- Pin every compose image as `tag@sha256:digest`, never `latest`; add the router container to `workspace.dsl` in the story that adds it.
- Federated decisions are all or nothing (403 problem+json) and fail closed (503 `iam_stale`); no database read on the gateway request path.
- Every new setting or compose variable gets a row in `docs/environment.md` in the same story.
- Run the DB-backed gates of a story only in the serialized verify step; run timing-sensitive e2e and load runs alone.

## Context and placement

All production code stays in the bounded context `authorization/iam` and the composition root `crates/service`; no context or crate is added, so `architecture.toml` is untouched and the story-1 scaffold rule does not apply.

### Domain (`crates/authorization/iam/domain`)

- `federation/subgraph.rs`: `SubgraphSchema` (service, routing URL, type definitions with kind, fields with argument lists and type references, `@key` field sets with `resolvable`, `@shareable` and `@external` marks), `SubgraphName` value object (service name mapped to a `join__Graph` enum value, uppercased, `-` → `_`).
- `federation/composition.rs`: `SupergraphComposer::compose(&[SubgraphSchema]) -> Result<Supergraph, CompositionErrors>`; `CompositionError { code, subgraph, coordinate, message }` with codes `UNSUPPORTED_DIRECTIVE`, `NOT_FEDERATION_V2`, `TYPE_KIND_MISMATCH`, `DEFINITION_MISMATCH`, `FIELD_TYPE_MISMATCH`, `ARGUMENT_MISMATCH`, `INVALID_FIELD_SHARING`, `KEY_MISMATCH`, `UNRESOLVABLE_ENTITY`, `EXTERNAL_NOT_KEY`, `ROOT_FIELD_CONFLICT`, `GRAPH_NAME_CONFLICT`, `SUPERGRAPH_TOO_LARGE`.
- `federation/supergraph.rs`: `Supergraph` (deterministic SDL text, owners per coordinate) and the printer for `link` v1.0 and `join` v0.3.
- `federation/registration.rs`: `SubgraphRegistration` aggregate (service, `RoutingUrl` value object: `http`/`https`, host required, no user info, no fragment, ≤ 2,048 bytes).
- Port `SubgraphSchemaParser` (`port/`), implemented in the application layer.
- `state/key.rs`, `state/model.rs`: new state kinds `openapi/{svc}/manifest`, `openapi/{svc}/{hash}/{chunk}`, `supergraph/manifest`, `supergraph/{hash}/{chunk}` with `OpenApiDocumentManifest`, `SupergraphManifest` and chunk payloads (1 MiB chunks, content addressed by sha256 computed in infrastructure).
- `route/fields.rs`: flag `federated` (requires `graphql`; service must be `federation`); reserved catalogue services `iam` and `federation`.

### Application (`crates/authorization/iam/application`)

- `graphql/subgraph_parser.rs`: `AsyncGraphQlSubgraphParser` (async-graphql `parse_schema`), accepting `extend schema @link(url: "https://specs.apollo.dev/federation/v2.x", import: [...])`; the catalogue parser `AsyncGraphQlSchemaParser` accepts the same SDL and derives keys as today.
- `command/register_subgraph.rs`, `command/remove_subgraph.rs`, `query/subgraphs.rs`; composition hook in `command/create_graphql_permissions.rs` and GraphQL retirement through a shared `ComposeSupergraph` service (loads registrations and latest active SDLs through a repository port, substitutes the candidate, composes, adds the supergraph to the unit-of-work change).
- REST handlers `http/subgraph.rs` and GraphQL resolvers (`registerSubgraph`, `removeSubgraph`, `subgraphs`), one use case each (ADR 0021); problem `/problems/supergraph-composition-failed` (422, `errors` member) mapped to GraphQL `VALIDATION_FAILED`.
- `gateway/openapi_merge/`: `ComponentPrefixer` (rename and `$ref` rewrite), `SchemaNormalizer` (3.0 → 3.1), `MergedDocumentAssembler` (operation selection through a route-coverage predicate, tags, servers, security, info) over `async_graphql::Value`.
- `gateway/snapshot_reads.rs`: `FederatedTypeGraph` from the snapshot supergraph (types, return types, possible types, owners from `@join__type` / `@join__field`), cached per supergraph hash.
- `gateway/request_authorizer/federated.rs`: `FederatedRequestAuthorizer` (coordinates → owners → keys; IAM root fields through `IamAccessGuard`; introspection rule; decision log).

### Infrastructure (`crates/authorization/iam/infrastructure`)

- Migrations: `iam_subgraphs(service PK, routing_url, created_at, updated_at)`, `iam_supergraphs(id, content_hash UNIQUE, sdl, policy_version, created_at, active)` with at most one active row, `iam_routes.federated BOOLEAN NOT NULL DEFAULT false`.
- Repositories for registrations and supergraphs; `persistence/state_writer.rs` writes the OpenAPI document and supergraph state rows in the change's transaction; `policy_snapshot/` decodes them into `SnapshotData` (documents per service, supergraph text and hash); the derived-state check covers them.

### Composition root (`crates/service`)

- `config.rs`: `GATEWAY_DOCS_HOSTS` (comma-separated hosts, default empty).
- `bootstrap/gateway/docs.rs`: on a docs host, `GET`/`HEAD /api/docs`, `/api/docs/openapi.json`, `/api/docs/{*file}` answered before route lookup and after the freshness check and the per-IP guard; merged-document cache (moka, single flight) keyed by host, documents digest and route-table version; sha256 `ETag`; viewer from `utoipa-swagger-ui`.
- `bootstrap/gateway/internal.rs`: `GET /internal/supergraph.graphql`.
- `bootstrap/gateway/pipeline.rs`: federated routes go to `FederatedRequestAuthorizer`; parse cache keyed by supergraph hash; forward to the router upstream.
- `graphql/schema.rs`: `enable_federation()`, entity resolver for `Role`; `iam_sdl()` exports the Federation v2 SDL; `openapi.rs` registers the subgraph routes.

### Local stack and delivery

- `docker-compose.yml`: `federation-router` (Hive Gateway, `tag@sha256`, profile `gateway`, polls `http://iam-gateway:9090/internal/supergraph.graphql`, configuration in `deploy/federation-router/`, header propagation of `authorization`, `x-request-id` and `x-iam-*` to subgraphs, no published public port) and `federation-stub` (stdlib Python on the pinned `python:3.13-alpine` digest, `scripts/ci/federation-stub.py`, SDL in `config/federation/stub-subgraph.graphql`, call counter at `GET /calls`). `config/upstream/*.json` map the upstream `federation-router`.
- `workspace.dsl`: container `federationRouter` with relationships gateway → router (HTTP), router → control (IAM subgraph), router → upstreamServices (subgraphs), router → gateway internal listener (supergraph polling).

## Decision records (summaries)

### ADR 0034: federation router, composition and authorization

- Router: Hive Gateway (MIT) primary; Apollo Router (ELv2) fallback only with a recorded owner decision; Cosmo Router rejected (Cosmo-specific execution configuration); query planning in Rust rejected.
- Composition: in IAM, Rust, restricted Federation v2 subset, at activation, retirement and registration change, 422 on error, deterministic supergraph SDL; delivery through the policy state and the gateway internal listener; router polls.
- Authorization: front-door check at the gateway against the supergraph; key of every owning subgraph per coordinate; IAM root fields through the IAM access guard; whole-request 403; fail closed on stale.

### ADR 0033: merged OpenAPI document

- Built by the gateway per docs host from the snapshot (documents published by IAM plus the gateway's route table), cached by digest, served anonymously on `GATEWAY_DOCS_HOSTS` only; prefixing of components, one tag per service, unified servers and security, 3.0 → 3.1 normalisation, size cap.

## Protected-file needs

None of the planned stories edits a protected file. One conditional need exists: if the pinned router image has a HIGH or CRITICAL finding without a fixed version, an entry in `.trivyignore` (protected) needs a maintainer approval with the `approved-config-change` label; Story 5.6 first tries a newer digest.

## Test strategy per layer

- Domain: unit tests and property tests (`proptest`) for composition rules, printer determinism and routing-URL validation; golden supergraph fixtures in `tests` beside the module.
- Application: unit tests for the subgraph parser, the merged-document assembler (fixture documents), the federated type graph and authorizer (allow, deny, shared owners, IAM root fields, introspection, unknown fields), handlers through `tower::oneshot`.
- Infrastructure: integration tests against PostgreSQL for migrations, repositories, state rows and snapshot decoding (DB-backed, serialized).
- Composition root: integration tests for the docs endpoints (200, 304, HEAD, stale 503, non-docs host passthrough), the internal supergraph endpoint and the federated pipeline (401 without upstream call, revoked 401, 403, 429, 413).
- E2E: `features/iam_gateway_docs.feature` (in-process, `@gateway`) and `features/iam_gateway_federation.feature` (`@federation`, against the compose stack with the real router, run in its own CI job).
- Load: k6 scenario `gateway-federation` with its own budgets.
