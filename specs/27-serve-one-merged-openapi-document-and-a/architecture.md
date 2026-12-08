# Architecture: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `create-architecture`. Inputs: `prd.md`, `research.md`. Revised on 2026-12-04 to the owner decisions A to E (`run-summary.md`). ADRs written by the stories: `docs/adr/0033-merged-openapi-document-served-by-the-gateway.md` (Story 1.3) and `docs/adr/0034-federation-router-composition-and-authorization-of-federated-requests.md` (Story 1.2).

## Tech Stack

- Rust toolchain 1.99.1, edition 2024
- Crates: axum, tokio, serde, serde_json, async-graphql 7.2.1 (parser, federation support), utoipa, utoipa-axum, utoipa-swagger-ui, sqlx with the postgres feature, krafka, arc-swap, moka, sha2, matchit, tower, tower-http (adds the compression-gzip, compression-br and compression-zstd features), async-compression (new, tokio feature), hyper, hyper-util, tracing, thiserror, uuid, cucumber, rstest, proptest

## Constraints

(a) Commit convention: commit each story with the hooks active as `<type>(#27): story N.M <title>` (type one of feat, fix, refactor, build, chore, ci, docs, style, perf, test). Stay on the branch the plugin checked out (`feat/27-serve-one-merged-openapi-document-and-a`) and never commit on `main`; never push, the plugin command pushes; never bypass a hook.

(b) Story dispatch: a story whose `Depends on:` stories are done is independent.
When the rust-backend-sdlc:rust-implementer agent is available, independent stories may run as parallel subagents under the DB rule; otherwise implement stories sequentially under the same DB rule.
DB rule: parallel agents run only the DB-free targets `make.format` (make format), `make.lint_code` (make lint-code), `make.unit_tests` (make unit-tests), `make.architecture` (make architecture) and `make.complexity` (make complexity); one serialized verify step at a time runs the DB-backed targets `make.setup_test_db` (make setup-test-db), `make.integration_tests` (make integration-tests), `make.tests_with_coverage` (make tests-with-coverage), `make.e2e_tests` (make e2e-tests) and `make.sqlx_prepare` (make sqlx-prepare). A target that reads not available is skipped and reported.

- No `#[allow]`; `#[expect]` only with a reason; 100 % line and function coverage; zero surviving mutants; no coverage or mutant exclusion.
- Never edit a file listed in `protected-config.toml` (for example `architecture.toml`, `deny.toml`, `make/gates.mk`, `make/tool-versions.mk`, `.trivyignore`, `tests/Load/utils/thresholdsBuilder.js`, the health p99 pointers); escalate a needed change for the `approved-config-change` label.
- No new external crate in a layer: application JSON uses `async_graphql::Value`; hashing, moka caches and compression stay in infrastructure or `crates/service`; GraphQL parsing stays in application.
- Never edit an applied migration; add one; refresh query metadata with `make.sqlx_prepare` in the story that adds a query.
- Regenerate contract snapshots in the story that changes a route or the schema; never edit them by hand.
- Pin the upstream router image as `tag@sha256:digest` in `deploy/federation-router/Dockerfile`, which compose and the manifests build; the manifests reference the built image by the release tag, pinned to its published digest at release like the service image; the router listens on loopback only, never behind a Service or a published port.
- Federated decisions are all or nothing (403 problem+json) and fail closed (503 `iam_stale`); no database read on the gateway request path; non-federated routes get no new per-request work.
- Every new cache is bounded; every new setting or compose variable gets a row in `docs/environment.md` in the same story.
- Lowering the gateway's 2 GiB memory request or adding a CPU limit is escalated to the owner, never decided by a story.
- Run the DB-backed gates of a story only in the serialized verify step; run timing-sensitive e2e and load runs alone.

## Context and placement

All production code stays in the bounded context `authorization/iam` and the composition root `crates/service`; no context or crate is added, so `architecture.toml` is untouched and the story-1 scaffold rule does not apply.

### Domain (`crates/authorization/iam/domain`)

- `federation/subgraph.rs`: `SubgraphSchema` (service, routing URL, type definitions with kind, fields with argument lists and type references, `@key` field sets with `resolvable`, `@shareable` and `@external` marks), `SubgraphName` value object (service name mapped to a `join__Graph` enum value, uppercased, `-` → `_`).
- `federation/composition.rs`: `SupergraphComposer::compose(&[SubgraphSchema]) -> Result<Supergraph, CompositionErrors>`; `CompositionError { code, subgraph, coordinate, message }` with codes `UNSUPPORTED_DIRECTIVE`, `NOT_FEDERATION_V2`, `TYPE_KIND_MISMATCH`, `DEFINITION_MISMATCH`, `FIELD_TYPE_MISMATCH`, `ARGUMENT_MISMATCH`, `INVALID_FIELD_SHARING`, `KEY_MISMATCH`, `UNRESOLVABLE_ENTITY`, `EXTERNAL_NOT_KEY`, `ROOT_FIELD_CONFLICT`, `GRAPH_NAME_CONFLICT`, `SUPERGRAPH_TOO_LARGE`.
- `federation/supergraph.rs`: `Supergraph` (deterministic SDL text, owners per coordinate) and the printer for `link` v1.0 and `join` v0.3.
- `federation/registration.rs`: `SubgraphRegistration` aggregate (service, `RoutingUrl` value object: `http`/`https`, host required, no user info, no fragment, ≤ 2,048 bytes; optional binding `upstreamId` and absolute `path`, Story 8.3).
- `trusted_document.rs`: `TrustedDocument` aggregate with `DocumentHash` (64 lowercase hex) and `ClientName` value objects, document ≤ 64 KiB; port `ContentHasher` (Story 7.1).
- Port `SubgraphSchemaParser` (`port/`), implemented in the application layer.
- `state/key.rs`, `state/model.rs`: new state kinds `openapi/{svc}/manifest`, `openapi/{svc}/{hash}/{chunk}`, `supergraph/manifest` (with the per-graph upstream bindings), `supergraph/{hash}/{chunk}`, `trusted-document/{hash}`, with `OpenApiDocumentManifest`, `SupergraphManifest`, chunk and trusted-document payloads (1 MiB chunks, content addressed by sha256 computed in infrastructure).
- `route/fields.rs`: flags `federated` (requires `graphql`; service must be `federation`) and `trustedDocumentsOnly` (requires `federated`); reserved catalogue services `iam` and `federation`.

### Application (`crates/authorization/iam/application`)

- `graphql/subgraph_parser.rs`: `AsyncGraphQlSubgraphParser` (async-graphql `parse_schema`), accepting `extend schema @link(url: "https://specs.apollo.dev/federation/v2.x", import: [...])`; the catalogue parser `AsyncGraphQlSchemaParser` accepts the same SDL and derives keys as today.
- `command/register_subgraph.rs`, `command/remove_subgraph.rs`, `query/subgraphs.rs`; composition hook in `command/create_graphql_permissions.rs` and GraphQL retirement through a shared `ComposeSupergraph` service (loads registrations and latest active SDLs through a repository port, substitutes the candidate, composes, adds the supergraph to the unit-of-work change).
- `command/register_trusted_document.rs`, `command/remove_trusted_document.rs`, `query/trusted_documents.rs`; executable-document validation through the existing document analyzer and `DocumentLimits::decision_api()`.
- REST handlers `http/subgraph.rs`, `http/trusted_document.rs` and GraphQL resolvers (`registerSubgraph`, `removeSubgraph`, `subgraphs`, `registerTrustedDocument`, `removeTrustedDocument`, `trustedDocuments`), one use case each (ADR 0021); problems `/problems/supergraph-composition-failed` (422, `errors` member, GraphQL `VALIDATION_FAILED`), `/problems/persisted_query_not_found` (400), `/problems/trusted_document_required` (403).
- `gateway/openapi_merge/`: `ComponentPrefixer` (rename and `$ref` rewrite), `SchemaNormalizer` (3.0 → 3.1), `MergedDocumentAssembler` (operation selection through a route-coverage predicate, tags, servers, security, info) over `async_graphql::Value`.
- `gateway/snapshot_reads.rs`: `FederatedTypeGraph` from the snapshot supergraph (types, return types, possible types, owners from `@join__type` / `@join__field`), one per supergraph hash; trusted-document and binding reads.
- `gateway/request_authorizer/federated.rs`: `FederatedRequestAuthorizer` (coordinates → owners → keys; IAM root fields through `IamAccessGuard`; introspection rule; decision log).
- `gateway/request_authorizer/federated_plan.rs`: `FederatedAuthorizationPlan` (required keys, IAM root fields, owners, bypass target with the single-owner rule), pure and variable-independent.

### Infrastructure (`crates/authorization/iam/infrastructure`)

- Migrations: `iam_subgraphs(service PK, routing_url, upstream_id NULL, path NULL, created_at, updated_at)`, `iam_supergraphs(id, content_hash UNIQUE, sdl, policy_version, created_at, active)` with at most one active row, `iam_trusted_documents(hash PK, client_name, document, created_by, created_at)`, `iam_routes.federated` and `iam_routes.trusted_documents_only` (`BOOLEAN NOT NULL DEFAULT false`).
- Repositories for registrations, supergraphs and trusted documents; the sha256 `ContentHasher`; `persistence/state_writer.rs` writes the new state rows in the change's transaction; `policy_snapshot/` decodes them into `SnapshotData` (documents per service, supergraph text, hash and bindings, trusted documents); the derived-state check covers them.

### Composition root (`crates/service`)

- `config.rs`: `GATEWAY_DOCS_HOSTS`, `GATEWAY_SUPERGRAPH_FILE`, `GATEWAY_ROUTER_URL` (loopback `http://` or `unix:`), `GATEWAY_ROUTER_READY_PATH`, `GATEWAY_ROUTER_POOL_IDLE`, `GATEWAY_ROUTER_PROTOCOL`, `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`, `GATEWAY_FEDERATION_BYPASS`, `GATEWAY_COMPRESSION_MIN_BYTES`.
- `bootstrap/gateway/docs.rs`: on a docs host, `GET`/`HEAD /api/docs`, `/api/docs/openapi.json`, `/api/docs/{*file}` answered before route lookup and after the freshness check and the per-IP guard; documents prebuilt per docs host when an applied snapshot changes the documents digest or route-table version (off the request path, swapped through `arc-swap`), stored as identity, gzip and br bytes (`async-compression`) with a sha256 `ETag` each; viewer from `utoipa-swagger-ui`.
- `bootstrap/gateway/supergraph_file.rs`: writes the applied supergraph to `GATEWAY_SUPERGRAPH_FILE` (temporary file, atomic rename, only on a hash change), metrics `iam_gateway_supergraph_file_writes_total{outcome}` and `iam_gateway_supergraph_info{hash}`; readiness input. Replaces the planned `GET /internal/supergraph.graphql`.
- `bootstrap/gateway/router_link.rs`: the router client (pooled loopback HTTP/1.1 or h2c, or a hyper-util connector over `tokio::net::UnixStream`) and the router readiness check used by `/internal/ready` and `/internal/startup` (at most once per second, 500 ms timeout).
- `bootstrap/gateway/federated_plan_cache.rs`: moka cache of plans keyed by (operation hash, supergraph hash), operation hash = sha256 of document and operation name; precomputation of trusted-document plans on snapshot apply; hit, miss and eviction metrics.
- `bootstrap/gateway/pipeline.rs`: federated routes go to `FederatedRequestAuthorizer` through the plan cache; persisted-query extension on federated routes (`pipeline/graphql.rs`); bypass to the bound upstream through `HyperUpstreamForwarder` or forwarding to the router link; `Accept-Encoding: identity` toward both; `tower-http` compression of federated responses above `GATEWAY_COMPRESSION_MIN_BYTES`; `iam_gateway_federated_requests_total{path}`.
- `graphql/schema.rs`: `enable_federation()`, entity resolver for `Role`; `iam_sdl()` exports the Federation v2 SDL; `openapi.rs` registers the subgraph and trusted-document routes.

### Local stack and delivery

- `docker-compose.yml`: `federation-router` (Hive Router, `tag@sha256`, profile `gateway`, `network_mode: service:iam-gateway`, listening on `127.0.0.1`, no `ports:`, configuration in `deploy/federation-router/router.config.yaml`: file source with `poll_interval`, propagation of `authorization`, `x-request-id` and `x-iam-*`, subgraph pool and timeouts), named volume `iam-gateway-supergraph` (read-write in `iam-gateway`, read-only in the router), and `federation-stub` (stdlib Python on the pinned `python:3.13-alpine` digest, `scripts/ci/federation-stub.py`, SDL in `config/federation/stub-subgraph.graphql`, call counter at `GET /calls`). One router per gateway service.
- Kubernetes (`deploy/kubernetes/`, none of it protected): `gateway-deployment.yaml` gains the router as a native sidecar (init container with `restartPolicy: Always`, probes, resources, read-only root file system), the `emptyDir` `supergraph` volume and the router settings; new `configmap-federation-router.yaml`; `networkpolicies*.yaml` egress for subgraphs; `service-iam-control.yaml` gets `trafficDistribution: PreferClose`; `hpa-iam-gateway.yaml` accounts for the sidecar; PDB and topology spread kept.
- `workspace.dsl`: container `federationRouter` (sidecar of the gateway) with relationships gateway → router (loopback HTTP or socket, supergraph file), router → control (IAM subgraph), router → upstreamServices (subgraphs), gateway → upstreamServices (bypass).

## Decision records (summaries)

### ADR 0034: federation router, composition and authorization

- Router (decision A): Hive Router (MIT, Rust, 0.x) primary; Cosmo Router (Apache-2.0) fallback; Apollo Router dropped (ELv2, slowest native router in the published benchmarks, paid GraphOS features); Grafbase excluded (maintenance mode); Hive Gateway replaced; query planning in Rust rejected. Benchmarks cited with their vendor bias and the many-plans result; Stories 1.1 and 9.4 measure locally.
- Deployment (decision B): one loopback sidecar per gateway pod; supergraph delivered as a file the gateway writes atomically from its applied snapshot and the router reloads with `poll_interval`; router readiness gates pod readiness.
- Composition: in IAM, Rust, restricted Federation v2 subset, at activation, retirement and registration change, 422 on error, deterministic supergraph SDL; delivery through the policy state.
- Authorization: front-door check at the gateway against the supergraph; key of every owning subgraph per coordinate; IAM root fields through the IAM access guard; whole-request 403; fail closed on stale.
- Fast path (decision D): trusted documents, plans cached per (operation hash, supergraph hash), router bypass for single-owner operations, compression once at the edge, socket or pooled loopback transport, pooled zone-local router-to-subgraph connections.

### ADR 0033: merged OpenAPI document

- Built by the gateway per docs host from the snapshot (documents published by IAM plus the gateway's route table), cached by digest, served anonymously on `GATEWAY_DOCS_HOSTS` only; prefixing of components, one tag per service, unified servers and security, 3.0 → 3.1 normalisation, size cap. Story 2.5 prebuilds it on snapshot change and Story 2.8 precompresses it (decision D4); the ADR text of Story 1.3 stays valid, operations docs record the prebuild.

## Non-functional design (owner decision C)

- Horizontal scaling: pods identical and stateless; per-pod state is the snapshot, the supergraph file and caches keyed by content hashes; no shared cache, no sticky sessions (NFR-15).
- Memory: router sidecar about 128/256 MiB request/limit (provisional, Stories 1.1, 9.4, 9.5); the owner's gateway target of about 64/128 MiB is measured and recorded but does not override the 2 GiB request (NFR-38 of the IAM design) without an owner confirmation (NFR-16).
- Latency: router hop at most 5 ms p99 at the smoke rate against the bypassed call (NFR-17); plan cache and precomputed trusted-document plans keep parsing off the hot path.
- Reliability: atomic file, readiness gating, bounded caches, fail closed (NFR-18, NFR-19); liveness never depends on the router.

## Protected-file needs

None of the planned stories edits a protected file. Conditional needs, each escalated for the `approved-config-change` label rather than edited: a `.trivyignore` entry if the pinned router image has a HIGH or CRITICAL finding without a fixed version (Story 5.6 first tries a newer digest); a `deny.toml` change if cargo-deny refuses a licence of the compression crates (Stories 2.8, 8.8; their licences are expected to be on the allow-list). The manifests under `deploy/kubernetes/`, `Cargo.toml` `[workspace.dependencies]`, the workflows and `tests/Load/config.json.dist` (outside the health pointers) are not protected.

## Test strategy per layer

- Domain: unit tests and property tests (`proptest`) for composition rules, printer determinism, routing-URL, binding and trusted-document validation; golden supergraph fixtures in `tests` beside the module.
- Application: unit tests for the subgraph parser, the merged-document assembler (fixture documents), the federated type graph, authorizer and plan (allow, deny, shared owners, IAM root fields, introspection, unknown fields, bypass target), handlers through `tower::oneshot`.
- Infrastructure: integration tests against PostgreSQL for migrations, repositories, state rows and snapshot decoding (DB-backed, serialized).
- Composition root: integration tests for the docs endpoints (200, 304, HEAD, encodings, prebuild counter, stale 503, non-docs host passthrough), the supergraph file writer, router readiness gating, the router link (socket and loopback pool), the plan cache, bypass and edge compression against fake router and subgraph servers, and the federated pipeline (401 without upstream call, revoked 401, 403, 429, 413, persisted queries).
- E2E: `features/iam_gateway_docs.feature` (in-process, `@gateway`) and `features/iam_gateway_federation.feature` (`@federation`, against the compose stack with the real router sidecar, run in its own CI job; trusted documents and bypass equivalence included).
- Load: k6 scenario `gateway-federation` with its own budgets and variants (router, bypass, trusted document) plus container memory sampling.
