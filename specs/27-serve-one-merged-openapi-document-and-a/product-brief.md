# Product Brief: one merged OpenAPI document and a federated GraphQL endpoint (issue #27)

Stage label: `create-brief`. Source: issue #27, `research.md` of this bundle, and the owner decisions of 2026-12-04 (`run-summary.md`).

## Problem

The frontend talks to Core, User, Notification and IAM through the API gateway, but every service exposes its own REST contract and its own GraphQL endpoint. The frontend has no single list of the REST operations it may call and cannot read data that spans services (a project from Core with its owner from User) in one request: it sends one request per service and joins the results itself. Today the gateway proxies each route to one service and authorizes a GraphQL request against that one service's active SDL; it is explicitly not federated (`specs/8-iam-scaffolding-and-spikes/research.md:412`). IAM already stores the active OpenAPI and GraphQL specification of every registered service.

## Affected users

- Frontend developers, who need one API reference and one GraphQL endpoint.
- Service teams (Core, User, Notification), who must know what to expose and how to register it.
- Operators of the gateway and IAM, who run the router and must keep authentication, revocation, rate limiting and freshness guarantees.
- Security reviewers, who need the authorization model of a cross-service request decided and recorded.

## Goals

1. Serve one OpenAPI 3.1 document per public host, built from the active specifications IAM stores, at `GET /api/docs/openapi.json`, with an HTML viewer at `GET /api/docs`, rebuilt whenever a specification is activated or retired (issue criteria 1 and 2).
2. Serve one federated GraphQL endpoint `POST /graphql` on the public listener, executed by Hive Router (MIT, Rust) running as a loopback sidecar in every gateway pod, with Apollo Federation v2 semantics (issue criterion 3, owner decisions A and B).
3. Keep authentication, token revocation, rate limiting and request limits in the gateway, in front of the router (issue criteria 4 and 5).
4. Decide and enforce authorization of a federated request (issue criterion 6) and refuse a subgraph SDL that does not compose at activation with 422 (issue criterion 7).
5. Record the decisions as ADRs and document what service teams must expose and how they register it.
6. Prove it end to end in the local compose stack with IAM's own subgraph and a stub subgraph, and keep `GET /ping` answering 200 (issue criterion 8).
7. Stay reliable, horizontally scalable, fast and small (owner decision C): identical stateless pods, no shared cache, no sticky sessions, bounded memory per pod, a small router hop, and the performance features of owner decision D (trusted documents, cached authorization plans, router bypass, prebuilt and precompressed merged document, cheap gateway-to-router transport, pooled router-to-subgraph connections with zone-local routing, compression once at the edge, measured pod sizing).

## Scope

In scope:

- Publication of the active OpenAPI documents and of the composed supergraph through the policy state; merged-document composition and serving on the gateway; viewer.
- Supergraph composition in IAM for a documented Federation v2 subset; subgraph registration; refusal at activation and retirement.
- Hive Router as the federation router, one loopback sidecar per gateway (compose service sharing the gateway's network namespace; native sidecar in `deploy/kubernetes/gateway-deployment.yaml`), pinned by digest and scanned, reading the supergraph file its gateway writes atomically; router readiness gating the pod readiness; a federated route type in the gateway; authorization of federated operations against the supergraph.
- Trusted documents (admin API with GraphQL parity, policy state, persisted-query hashes on federated routes, optional trusted-only routes); authorization plans cached per operation and supergraph hash; router bypass for single-subgraph operations; compression of federated responses at the gateway; prebuilt and precompressed merged document; gateway-to-router transport over a Unix domain socket or pooled loopback connections; router-to-subgraph pooling and `trafficDistribution: PreferClose`; pod sizing in the Kubernetes manifests.
- IAM's schema exposed as a Federation v2 subgraph (entity `Role`); a stub subgraph for the end-to-end proof.
- Contract snapshots, unit, integration, cucumber end-to-end and k6 coverage; operator and service-team documentation; ADRs 0033 and 0034.

Out of scope:

- Changes in the Core, User and Notification repositories (issue assumption).
- Query planning written in Rust; connector mappings for REST-only services; federation directives outside the supported subset; a hosted schema registry; automatic persisted queries registered by clients; Apollo Router (ELv2, dropped), Grafbase Gateway (archived) and Hive Gateway (replaced); lowering the gateway's 2 GiB memory request or adding a CPU limit without an owner confirmation.

## Measurable success criteria

| Id | Criterion | Traces to |
| --- | --- | --- |
| SC-1 | With two services active on a docs host, `GET /api/docs/openapi.json` returns 200 `application/json`, `openapi` starts with `3.1`, `paths` holds both services' operations, `tags` names both services | issue criterion 1 |
| SC-2 | After `POST /api/openapi-specs/{id}/retirement`, the next GET returns 200 without that service's paths | issue criterion 2 |
| SC-3 | With a valid token and two active subgraphs, one query selecting a field of each subgraph (one through an entity reference) returns 200 with both fields in `data` and no `errors` | issue criterion 3 |
| SC-4 | Without `Authorization`, `POST /graphql` returns 401 problem+json and the stub subgraph's call counter is unchanged | issue criterion 4 |
| SC-5 | With a revoked session, `POST /graphql` returns 401 problem+json | issue criterion 5 |
| SC-6 | With a token lacking the key of one selected field, `POST /graphql` returns 403 problem+json and no data | issue criterion 6 |
| SC-7 | Activating a non-composing subgraph SDL returns 422 problem+json naming the composition error, and the served supergraph hash is unchanged | issue criterion 7 |
| SC-8 | `GET /ping` returns 200 throughout | issue criterion 8 |
| SC-9 | Every gate of the verification list passes: 100 % line and function coverage, zero surviving mutants, zero clippy, complexity and architecture findings, zero HIGH/CRITICAL image findings for the service and router images, smoke load budgets met | repository bars |
| SC-10 | A registered trusted document sent by hash returns the same `data` as the inline query; an unknown hash returns 400 and a trusted-only route refuses an inline query with 403 | owner decision D1 |
| SC-11 | A single-subgraph operation answers identically with router bypass on and off, and the metric shows the bypass path | owner decision D2 |
| SC-12 | Under the smoke load the router hop adds at most 5 ms p99 and the router sidecar's peak memory stays under its request (about 128 MiB); the gateway's measured memory is recorded against the owner's target | owner decision C |
| SC-13 | The router never serves a supergraph its gateway has not applied; a pod whose router is unready is unready | owner decision B |
