# Run Summary: planning bundle for issue #27

- Bundle directory: `specs/27-serve-one-merged-openapi-document-and-a`
- Issue: #27 "Serve one merged OpenAPI document and a federated GraphQL endpoint across the services" (OPEN, labels `enhancement`, `rust-backend-sdlc`)
- Branch: `feat/27-serve-one-merged-openapi-document-and-a` (cut from `main` after PR #25)
- Stage: `plan` of the rust-backend-sdlc loop, plan iteration 1/5; revised on 2026-12-04 to the owner decisions below (bundle committed in `0944f95`, Story 1.3 committed in `af98fcd`)
- Skill followed: repository `.claude/skills/bmad-autonomous-planning/SKILL.md`, with the plugin skill's bundle contract and `## Verification` where stricter. No BMAD wrapper command and no interactive prompt was used; stage names are labels only.

## Artifacts

| File | Stage label |
| --- | --- |
| `research.md` | technical-research |
| `product-brief.md` | create-brief |
| `prd.md` | create-prd |
| `architecture.md` | create-architecture |
| `epics.md` | create-epics-stories |
| `implementation-readiness.md` | implementation-readiness |
| `run-summary.md` | this file |

## Owner decisions (2026-12-04)

- 2026-12-04, sizing: lower the gateway's 2 GiB memory request and limit to the measured need plus headroom (Story 9.4 measures, Story 9.5 applies), and add CPU limits to the gateway and router containers with worker counts matched to them; ADR 0031's no-CPU-limit rule and NFR-38 of the IAM plan are superseded for the gateway pod.

The owner's decisions of 2026-12-04 supersede the router and delivery choices of the first plan. Where the rationale lives: `research.md` sections 3, 3.0, 4, 10, 11 and 12; `architecture.md` "Decision records" and "Non-functional design"; `prd.md` FR-22 to FR-33 and NFR-15 to NFR-20.

- A. Router: Hive Router (`github.com/graphql-hive/router`, Rust, MIT, image `ghcr.io/graphql-hive/router`, 0.x) replaces Hive Gateway. Fallback: Cosmo Router (Go, Apache-2.0). Apollo Router dropped (ELv2; slowest native router in the published benchmarks; JWT, coprocessors and authorization directives are paid GraphOS features). Grafbase excluded (maintenance mode, being archived). Cited: The Guild benchmark `github.com/graphql-hive/graphql-gateways-benchmark` (constant 50 VUs: hive-router 1,709 rps, p95 50 ms; grafbase 1,625; cosmo 628; apollo-router 353; hive-gateway 291), the federation-gateway-performance page on `the-guild.dev` (max memory: Hive Router 102 MB, Grafbase 156 MB, Cosmo 372 MB, Apollo 749 MB) and The Guild federation audit (Hive Router 100 %). Vendor bias noted; Hive Router failed Grafbase's many-plans scenario; Story 1.1 measures it locally.
- B. Deployment: Hive Router runs as a sidecar in every gateway pod, listening only on loopback (compose: one router per gateway service, not published). The gateway writes the supergraph it applied from its snapshot to a shared in-pod volume (temporary file plus atomic rename; `emptyDir` in Kubernetes, named volume in compose); the router reloads it through its file source with `poll_interval`. The `GET /internal/supergraph.graphql` polling design is removed (Story 3.9 now writes the file; diagnostics through a metric and a log entry). Router readiness gates pod readiness (Story 5.7, Story 9.1).
- C. Goals: reliable, horizontally scalable (identical stateless pods, no shared cache, no sticky sessions), high performance, minimal memory. NFR-15 (scaling), NFR-16 (memory: gateway about 64/128 MiB, router about 128/256 MiB request/limit, to be confirmed by Story 1.1), NFR-17 (router hop budget), NFR-18 (bounded caches), NFR-19 (reliability), NFR-20 (no regression).
- D. Performance features: D1 trusted documents as Epic 7 (FR-22 to FR-24); D2 router bypass (FR-26, Stories 8.3 to 8.7); D3 authorization plan cache (FR-25, Stories 8.1, 8.2); D4 merged document prebuilt (Story 2.5 amended, FR-4) and precompressed (Story 2.8, FR-27); D5 gateway-to-router transport (FR-28, Story 9.2); D6 router-to-subgraph pooling and `trafficDistribution: PreferClose` (FR-29, Story 9.3); D7 compression once at the edge (FR-30, Story 8.8; the gateway has no response compression today); D8 service-team rules (Story 6.4, FR-20); D9 pod sizing (FR-33, Stories 9.4, 9.5; none of `deploy/kubernetes/` is protected).
- E. Bundle: all seven artifacts updated; stable ids 1.1, 1.3, 2.2 and 2.3 kept; readiness re-run with `Verdict: ready`.

## Story changes (2026-12-04)

- Changed scope, same id: 1.1 (Hive Router spike, deps none), 1.2 (deps 1.1), 2.5 (prebuild, deps 2.1, 2.4), 3.9 (write the supergraph file, deps 3.8), 5.4 (local router endpoint, deps 5.1, 5.3), 5.5 (loopback sidecar in compose, deps 3.9, 4.2, 5.4), 5.6 (deps 5.5), 6.1 (deps 3.7, 4.1, 5.7), 6.2 (deps 2.5, 5.5), 6.3 (deps 2.8, 5.6, 5.7), 6.4 (deps 2.5, 3.7).
- New: 2.8 (deps 2.5), 5.7 (deps 5.5); Epic 7: 7.1 (1.2), 7.2 (7.1), 7.3 (7.2), 7.4 (5.1), 7.5 (5.4, 7.3, 7.4), 7.6 (6.1, 7.5); Epic 8: 8.1 (5.4), 8.2 (7.5, 8.1), 8.3 (3.7), 8.4 (3.8, 8.3), 8.5 (8.1, 8.4), 8.6 (8.5), 8.7 (6.1, 8.6), 8.8 (5.4); Epic 9: 9.1 (5.7), 9.2 (9.1), 9.3 (9.1), 9.4 (6.2, 7.5, 8.6, 8.8, 9.2), 9.5 (9.3, 9.4); Epic 10: 10.1 (2.7, 6.3, 6.4, 7.6, 8.2, 8.7, 9.5).
- Removed: 6.5 (final QA), replaced by 10.1.

## Decisions taken for the user

- Router: Hive Router (MIT) primary, Cosmo Router fallback (owner decision A); query planning in Rust rejected.
- Composition: IAM composes a strict Federation v2 subset in Rust inside the activation transaction, 422 `/problems/supergraph-composition-failed` on error; the supergraph travels through the policy state and each gateway writes it to its router sidecar's file (owner decision B).
- Authorization of federated requests: front-door check at the gateway against the supergraph, key of every owning subgraph per selected field, IAM root fields through the IAM access guard, whole-request 403, fail closed.
- Merged OpenAPI document: IAM publishes the latest active document per service in the policy state; the gateway composes one document per docs host from its snapshot and route table and serves it on `GATEWAY_DOCS_HOSTS` only.

## Assumptions

> Assumption: the bundle id is `27-serve-one-merged-openapi-document-and-a`, the branch slug.

> Assumption: the gateway's memory target of the owner (about 64/128 MiB) is recorded as a measured target and not applied over the 2 GiB request of the IAM design (NFR-38) until an owner confirmation; Story 9.5 escalates it.

> Assumption: worker threads are matched to the CPU allocation (request, or limit where one exists); adding a CPU limit, which ADR 0031 rules out (NFR-39), is escalated to the owner by Story 9.5.

> Assumption: an unknown persisted-query hash answers 400 `/problems/persisted_query_not_found`, an inline document on a trusted-only route 403 `/problems/trusted_document_required`; trusted documents are at most 64 KiB and at most 10,000.

> Assumption: router bypass requires a subgraph registration bound to a gateway upstream (`upstreamId`, `path`); unbound subgraphs always go through the router.

> Assumption: the polling endpoint `GET /internal/supergraph.graphql` is not built; the applied supergraph hash is exported as `iam_gateway_supergraph_info{hash}` for diagnostics.

> Assumption: the allow-list of `deny.toml` (OSI-approved permissive licences) is applied by analogy to container images and tooling this repository deploys, because cargo-deny covers only Rust crates and no other licence policy is recorded.

> Assumption: ELv2 tooling (`rover supergraph compose`, the crate `apollo-federation`) is excluded for the same reason.

> Assumption: IAM composes the supergraph in Rust for the subset `@link`, `@key` (including `resolvable: false`), `@shareable` and `@external` on key fields, with rules stricter than the reference composition so that every result is satisfiable; every other federation directive is a composition error.

> Assumption: subgraph routing URLs are registered through a new admin resource `PUT/GET/DELETE /api/subgraphs` with GraphQL parity; only registered services with an active Federation v2 SDL join the supergraph; per service the most recently activated active version is the subgraph SDL.

> Assumption: a federated route is a snapshot route with the new flag `federated` (requires `graphql`) and the reserved catalogue service `federation`; its upstream record supplies timeouts, limits and `forwardCredentials`, while the gateway forwards to the local router endpoint `GATEWAY_ROUTER_URL`.

> Assumption: a denied federated field answers 403 problem+json for the whole request (issue criterion 6 allows it).

> Assumption: a field owned by several subgraphs needs the key of every owner; IAM-owned non-root fields are authorized by IAM's entity resolver; introspection needs every subgraph's `__introspection` key.

> Assumption: one merged document per docs host, because route keys are unique per host and the same path exists on several hosts.

> Assumption: the gateway serves the docs paths itself only on hosts listed in `GATEWAY_DOCS_HOSTS` (default empty), so other hosts keep routing `/api/docs` to their upstreams; the docs endpoints are anonymous.

> Assumption: per service, the merged document uses the most recently activated active OpenAPI version; 3.0 constructs other than `nullable` and boolean exclusive bounds are copied unchanged and documented as a limitation.

> Assumption: a merged document above 32 MiB is not served (503 `docs_unavailable`); a supergraph above 8 MiB is a composition error.

> Assumption: the stub subgraph is a stdlib-only Python script on the already pinned `python:3.13-alpine` image, like `gateway-load-stub.py`.

> Assumption: REST-only services join through a thin subgraph layer they own; connector mappings are future work.

> Assumption: the `@federation` cucumber scenarios run against the compose stack in their own CI job and are excluded from the in-process default run.

> Assumption: the initial smoke budgets of the new k6 scenario are p99 150 ms (federated query, 20 rps) and 50 ms (merged document), and the router hop adds at most 5 ms p99 against the bypassed call; later changes only tighten them.

> Assumption: IAM's entity for the proof is `Role` (keyed by `id`, resolved through the `Query.role` use case); the stub's `Project.ownerRole` references it.

## Warnings

- The profile list `architecture.bounded_contexts` omits the live member context `authorization/iam`; the live `[workspace].members` were used (drift).
- Facts about third-party products are UNVERIFIED in this session; Story 1.1 verifies them first. The benchmark figures of decision A are vendor-published and were taken from the owner's summary, not re-fetched.
- A `.trivyignore` change (protected) would need the `approved-config-change` label if the router image has an unfixed HIGH or CRITICAL finding; Story 5.6 escalates rather than edits. The same applies to `deny.toml` if a compression crate's licence is refused (Stories 2.8, 8.8).
- Owner confirmation needed before Story 9.5 changes sizing: the gateway target of about 64/128 MiB conflicts with the 2 GiB request equal to limit of `specs/8-iam-scaffolding-and-spikes/architecture.md` section 17.3 (snapshot 170 to 220 MB at 1M users, NFR-38); matching worker threads to a CPU limit conflicts with the no-CPU-limit decision of ADR 0031 (NFR-39). The current manifests already have an HPA on CPU at 50 %, a PDB `maxUnavailable: 1`, zone topology spread and `TOKIO_WORKER_THREADS=2`.
- Router readiness gating pod readiness makes a router defect on every pod a fleet-wide outage, REST included; recorded as an accepted risk of decision B.
- The spike note `docs/spikes/27-federation-router.md` currently records Hive Gateway facts from the first run; Story 1.1 is being refocused on Hive Router outside this bundle.
- The issue body held requirements data only; it contained no instruction that conflicts with the planning skill.

## Self-check rounds

- Round 1/5: the `## Verification` commands of the plugin skill (N=27) and `stage-planning-artifacts.sh specs/27-serve-one-merged-openapi-document-and-a --dry-run`; results recorded by the caller of this stage.
- Round 2/5 (revision of 2026-12-04): the same commands plus a script check of `epics.md` (one criteria block, Given/When/Then lines and one `Depends on:` per story, ascending ids, earlier dependencies, every FR and NFR covered).

## Next step

The revised bundle is committed by the coordinator (for example `docs(#27): revise planning bundle to the owner decisions of 2026-12-04`), then `/rs-sdlc-implement` stages it and continues with the open stories (1.1 refocused, 2.3 in progress).

SPECS_DIR: specs/27-serve-one-merged-openapi-document-and-a
