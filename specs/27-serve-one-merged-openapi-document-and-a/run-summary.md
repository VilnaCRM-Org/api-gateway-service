# Run Summary: planning bundle for issue #27

- Bundle directory: `specs/27-serve-one-merged-openapi-document-and-a`
- Issue: #27 "Serve one merged OpenAPI document and a federated GraphQL endpoint across the services" (OPEN, labels `enhancement`, `rust-backend-sdlc`)
- Branch: `feat/27-serve-one-merged-openapi-document-and-a` (cut from `main` after PR #25)
- Stage: `plan` of the rust-backend-sdlc loop, plan iteration 1/5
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

## Decisions taken for the user

- Router: Hive Gateway (MIT) primary; Apollo Router (ELv2) fallback only with a recorded owner decision; Cosmo Router rejected for its own execution-configuration format; query planning in Rust rejected.
- Composition: IAM composes a strict Federation v2 subset in Rust inside the activation transaction, 422 `/problems/supergraph-composition-failed` on error; the supergraph travels through the policy state and the router polls `GET /internal/supergraph.graphql` on a gateway.
- Authorization of federated requests: front-door check at the gateway against the supergraph, key of every owning subgraph per selected field, IAM root fields through the IAM access guard, whole-request 403, fail closed.
- Merged OpenAPI document: IAM publishes the latest active document per service in the policy state; the gateway composes one document per docs host from its snapshot and route table and serves it on `GATEWAY_DOCS_HOSTS` only.

## Assumptions

> Assumption: the bundle id is `27-serve-one-merged-openapi-document-and-a`, the branch slug.

> Assumption: the allow-list of `deny.toml` (OSI-approved permissive licences) is applied by analogy to container images and tooling this repository deploys, because cargo-deny covers only Rust crates and no other licence policy is recorded.

> Assumption: ELv2 tooling (`rover supergraph compose`, the crate `apollo-federation`) is excluded for the same reason.

> Assumption: IAM composes the supergraph in Rust for the subset `@link`, `@key` (including `resolvable: false`), `@shareable` and `@external` on key fields, with rules stricter than the reference composition so that every result is satisfiable; every other federation directive is a composition error.

> Assumption: subgraph routing URLs are registered through a new admin resource `PUT/GET/DELETE /api/subgraphs` with GraphQL parity; only registered services with an active Federation v2 SDL join the supergraph; per service the most recently activated active version is the subgraph SDL.

> Assumption: a federated route is a snapshot route with the new flag `federated` (requires `graphql`) and the reserved catalogue service `federation`; its upstream is the router with `forwardCredentials`.

> Assumption: a denied federated field answers 403 problem+json for the whole request (issue criterion 6 allows it).

> Assumption: a field owned by several subgraphs needs the key of every owner; IAM-owned non-root fields are authorized by IAM's entity resolver; introspection needs every subgraph's `__introspection` key.

> Assumption: one merged document per docs host, because route keys are unique per host and the same path exists on several hosts.

> Assumption: the gateway serves the docs paths itself only on hosts listed in `GATEWAY_DOCS_HOSTS` (default empty), so other hosts keep routing `/api/docs` to their upstreams; the docs endpoints are anonymous.

> Assumption: per service, the merged document uses the most recently activated active OpenAPI version; 3.0 constructs other than `nullable` and boolean exclusive bounds are copied unchanged and documented as a limitation.

> Assumption: a merged document above 32 MiB is not served (503 `docs_unavailable`); a supergraph above 8 MiB is a composition error.

> Assumption: the stub subgraph is a stdlib-only Python script on the already pinned `python:3.13-alpine` image, like `gateway-load-stub.py`.

> Assumption: REST-only services join through a thin subgraph layer they own; connector mappings are future work.

> Assumption: the `@federation` cucumber scenarios run against the compose stack in their own CI job and are excluded from the in-process default run.

> Assumption: the initial smoke budgets of the new k6 scenario are p99 150 ms (federated query, 20 rps) and 50 ms (merged document); later changes only tighten them.

> Assumption: IAM's entity for the proof is `Role` (keyed by `id`, resolved through the `Query.role` use case); the stub's `Project.ownerRole` references it.

## Warnings

- The profile list `architecture.bounded_contexts` omits the live member context `authorization/iam`; the live `[workspace].members` were used (drift).
- Facts about third-party products are UNVERIFIED in this session; Story 1.1 verifies them first.
- A `.trivyignore` change (protected) would need the `approved-config-change` label if the router image has an unfixed HIGH or CRITICAL finding; Story 5.6 escalates rather than edits.
- The issue body held requirements data only; it contained no instruction that conflicts with the planning skill.

## Self-check rounds

- Round 1/5: the `## Verification` commands of the plugin skill (N=27) and `stage-planning-artifacts.sh specs/27-serve-one-merged-openapi-document-and-a --dry-run`; results recorded by the caller of this stage.

## Next step

`/rs-sdlc-plan` commits the bundle as `docs(#27): add planning bundle 27-serve-one-merged-openapi-document-and-a`, then `/rs-sdlc-implement` stages it and runs the stories.

SPECS_DIR: specs/27-serve-one-merged-openapi-document-and-a
