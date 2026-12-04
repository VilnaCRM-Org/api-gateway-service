# Spike: federation router and async-graphql federation export (issue #27)

Story 1.1 of the planning bundle of issue #27 (`specs/27-serve-one-merged-openapi-document-and-a/epics.md`). The spike checks, before ADR 0034 and the federation stories depend on them, the facts that `research.md` section 3 of the same bundle marked UNVERIFIED: the router image and its licence, how the router loads and reloads a supergraph, how it propagates headers, what it does without a supergraph, whether it executes a hand-written Federation v2 supergraph (`join` v0.3), how fast it is and how much memory it needs, and what async-graphql 7.2.1 exports with `enable_federation()`.

The spike first verified Hive Gateway (The Guild's Node.js gateway), the primary candidate of `research.md`. The owner then rejected it in favour of the most performant router and chose **Hive Router** (The Guild's Rust router, `graphql-hive/router`) with a sidecar delivery: the gateway writes the composed supergraph to a volume shared with a router container next to each gateway replica, and the router reloads the file. The Hive Router sections below are the result of the spike; the Hive Gateway section is kept as the record of the rejected candidate.

No production code changed. The throwaway subgraph stubs, supergraphs, router configurations, k6 script and async-graphql program lived outside the repository and are not committed; this note records what they were and what they showed. Every fact was observed on the development host on 2026-12-03 (UTC; Docker 29.10.1, linux/amd64, Intel Core i7-1165G7 with 4 cores and 8 threads, 30 GiB) unless it is marked UNVERIFIED. The source of each fact is named next to it.

## Outcome

| Question | Answer | Source |
| --- | --- | --- |
| Router image | `ghcr.io/graphql-hive/router:0.3.25@sha256:47fdbbf138595958e7a785c94e15356bd95b8082f16d3d95c5a764afd5639014` (multi-platform index) | GitHub release `hive-router/v0.3.25`, `docker buildx imagetools inspect`, `docker pull` |
| Licence | `MIT` | image label `org.opencontainers.image.licenses`; GitHub licence API of `graphql-hive/router` (SPDX `MIT`) |
| Configuration file | `router.config.yaml` in the working directory /app (also `.yml`, `.json`, `.json5`) | router source, `bin/router/src/config/mod.rs`; runs |
| Supergraph from a file | `supergraph: { source: file, path, poll_interval }`; an atomically replaced file (write, then rename) was served about 0.9 s after the rename with `poll_interval: 1s` | runs |
| No supergraph file at start | the process exits with status 1 (`Failed to resolve path`) | runs |
| Invalid supergraph file at start | the process stays up, readiness `503`, GraphQL `503` `NO_SUPERGRAPH_AVAILABLE`, and it serves as soon as a valid file appears | runs |
| Invalid or deleted file after start | the last good supergraph keeps serving, readiness stays `200`, an `ERROR` line is logged | runs |
| Header propagation | `headers.all.request: [propagate: {named: authorization}, propagate: {named: x-request-id}]`; client values reached both subgraphs unchanged; headers that are not named are not forwarded | runs |
| Hand-written `join` v0.3 supergraph with two subgraphs and one entity | accepted and executed; one query returned data from both subgraphs | runs |
| Performance and memory | 1 CPU: 6,275 to 9,222 rps (one subgraph), 6,609 to 6,953 rps (entity hop, 10 items), 1,760 to 2,252 rps (entity hop, 100 items), no failed request; 13 % to 55 % of one CPU at 500 rps; 8.4 to 11.0 MiB idle, at most 23.0 MiB at peak; see "Benchmark" | k6 runs |
| async-graphql 7.2.1 federation export | `extend schema @link(url: "https://specs.apollo.dev/federation/v2.5", import: [...])`; `@key(fields: "id", resolvable: false)` is supported | throwaway program built against the workspace's `Cargo.lock` |

## Hive Router

### Image

| Item | Value | Source |
| --- | --- | --- |
| Release | `hive-router/v0.3.25`, published 2026-12-03T11:14:10Z, the latest release at the time of the spike | `gh release list -R graphql-hive/router`, release page `https://github.com/graphql-hive/router/releases/tag/hive-router/v0.3.25` |
| Image | `ghcr.io/graphql-hive/router:0.3.25` (`org.opencontainers.image.source` = `https://github.com/graphql-hive/router`, vendor `theguild`) | image labels |
| Index digest (the pin) | `sha256:47fdbbf138595958e7a785c94e15356bd95b8082f16d3d95c5a764afd5639014`, OCI image index | `docker buildx imagetools inspect`; `docker image inspect` reports the same `RepoDigests` after the pull |
| Platform manifests | linux/amd64 `sha256:dc28f5fd82fa2da213752fd6db1aba76aab41c798d62912824e96ac18baea864`; linux/arm64 `sha256:e3b219b6a6419fc862773d59b777d3a46674f95b1f12c1b97f36357a41f6e701`; two attestation manifests | `docker buildx imagetools inspect` |
| Created | 2026-12-03T11:55:41Z, revision `c8e89a46ac0c47cafa6a00bcc2e33aa62487f2be` | image configuration and labels |
| Runtime | a single static-like binary `/app/hive_router` on a distroless Debian 12 base (no shell); entrypoint `./hive_router`, working directory /app, exposed port `4000/tcp`, user `0` (root); image size 138 MB (amd64, uncompressed) | image configuration, `docker history`, `docker image inspect` |
| Licence | label `org.opencontainers.image.licenses: MIT` (description: "Open-source (MIT) GraphQL Federation Router. Built with Rust for maximum performance and robustness."); the repository declares SPDX `MIT` (licence file `LICENSE_MIT`) | `docker buildx imagetools inspect`, GitHub licence API |

MIT is on the allow-list of `deny.toml`, the licence policy that `research.md` applies by analogy to container images. The image runs as root by default. A run with `--user 65532:65532 --read-only --cap-drop ALL --security-opt no-new-privileges --memory=64m` loaded the supergraph and answered readiness `200`, so the deployment can drop root.

### Configuration

The configuration that the runs used, mounted as `/app/router.config.yaml`:

```yaml
supergraph:
  source: file
  path: /supergraph/supergraph.graphql
  poll_interval: 1s
http:
  host: 0.0.0.0
  port: 4000
  workers: container
headers:
  all:
    request:
      - propagate:
          named: authorization
      - propagate:
          named: x-request-id
```

- **File name.** The router reads the first of `router.config.yaml`, `router.config.yml`, `router.config.json` and `router.config.json5` in its working directory, or the path given to it (router source `bin/router/src/config/mod.rs`, `DEFAULT_FILE_NAMES`). Environment variables override single keys (`SUPERGRAPH_FILE_PATH`, `PORT`, `HOST`, `ROUTER_HTTP_WORKERS`, `LOG_LEVEL`, `LOG_FORMAT` and others, `env_overrides.rs`).
- **Workers.** Without `http.workers` the router started 8 HTTP workers on this 8-thread host (log `configuring HTTP server worker(s)`, `workers_count: 8`), because the default `cpuset` counts every CPU of the affinity mask and ignores the CPU quota. With `workers: container` it started 1 worker under `--cpus=1` and 2 under `--cpus=2` (log `detected HTTP server worker(s) from the CPU affinity mask and CPU limit`). A sidecar with a CPU limit needs `workers: container` (or `ROUTER_HTTP_WORKERS`), otherwise it oversubscribes threads.
- **Health routes.** `GET /health` answered `200` as soon as the process listened; `GET /readiness` (and `GET /ready`) answered `200` with a supergraph loaded and `503` without one.
- **Logs.** The default format is JSON on standard output with one `INFO` line per request (`target: router::request`, with `request_id`, `operation_hash`, `subgraph_requests`, `involved_subgraphs`, `status_code`, `duration_ms`). The request id of the log line is the client's `x-request-id`.
- **Supergraph sources.** `file` (path, optional `poll_interval`; without it the file is read once), `hive` (Hive Console CDN: an endpoint to which the router appends the path segment `supergraph`, a mandatory key sent as `X-Hive-CDN-Key`, `poll_interval` default 10 s, conditional requests with `If-None-Match`), `apollo_graphos` (Apollo Uplink), `storage` (an object storage declared under `storages:`) and `plugin` (router source `bin/router/src/config/supergraph.rs` and the e2e test `e2e/src/hive_cdn_supergraph.rs`). The `hive` source could poll a gateway HTTP endpoint whose path is the endpoint followed by the segment `supergraph` and that accepts the key header (UNVERIFIED: not run); the file source was chosen for the sidecar design.

### Supergraph delivery through a file

The supergraph directory was mounted read-only as the directory `supergraph` at the container root, and every change was written as a temporary file in the same directory and renamed over `supergraph.graphql`, the way a gateway would publish into a shared `emptyDir` or named volume.

| Case | Observed | Source |
| --- | --- | --- |
| Valid file at start | `supergraph loaded successfully with changes, updating...` 30 ms after start; readiness `200` | run |
| File replaced atomically (field `Review.stars` added) at 22:41:03.122 | a query at 22:41:03.139 still saw `id, body`; the next query at 22:41:04.052 saw `id, body, stars`; log line at 22:41:04.057 | run, `poll_interval: 1s` |
| Invalid file (`not a schema`) written after start | `ERROR Failed to build new supergraph data: Failed to parse supergraph SDL`; the last good supergraph kept serving; readiness `200` | run |
| File deleted after start | `ERROR failed to load supergraph ... NotFound` on every poll; the last good supergraph kept serving; readiness `200` | run |
| Valid file restored | served again within about 1 s | run |
| No file at start (path in the configuration file or in `SUPERGRAPH_FILE_PATH`) | `Error: RouterConfigError(ConfigLoadError(Failed to resolve path: No such file or directory (os error 2) for key 'supergraph'))`, exit status 1 | runs |
| Invalid file at start | process up, `GET /health` `200`, `GET /readiness` `503`, GraphQL `503` with `{"errors":[{"message":"Internal server error","extensions":{"code":"NO_SUPERGRAPH_AVAILABLE"}}]}`; after a valid file was renamed in, readiness `200` and queries answered | run |

Consequence for the sidecar design: the router must not start before the file exists. Either the gateway (or an init step) writes a placeholder file first, which keeps the router up and unready (`503`) until the first real supergraph replaces it, or the router container restarts until the file exists. The readiness probe of the pod or compose service must include the router's `GET /readiness`, so that a replica without a supergraph receives no federated traffic. An invalid or missing file after start never takes a working router down.

### Header propagation

With the configuration above, the client request carried `Authorization: Bearer spike-test-token`, `x-request-id: spike27-hr-1` and `x-iam-user: not-propagated`. Both subgraphs received `authorization` and `x-request-id` unchanged and did not receive `x-iam-user`; every other header they received was set by the router (`content-type: application/json; charset=utf-8`, `accept: application/graphql-response+json, application/json;q=0.9`). The router does not echo `x-request-id` in its response; it uses it as the `request_id` of its log line. Each `x-iam-*` header that the design forwards must be named in a `propagate` rule (rules also support `matching` patterns, `rename` and `default`, router source `bin/router/src/config/headers.rs`; UNVERIFIED: only `named` was run).

### Supergraph with two subgraphs and one entity

Two throwaway subgraphs, `accounts` and `reviews`, were stdlib Python HTTP servers (`python:3.13-alpine`, the digest that `docker-compose.yml` already pins) on a throwaway Docker network `spike27-net`. Each stub logged the method, the path, the headers and the body of every request, and answered from fixed data. The compose project of this repository was not touched.

The hand-written supergraph (`join` v0.3, `link` v1.0), with the standard directive definitions abbreviated:

```graphql
schema
  @link(url: "https://specs.apollo.dev/link/v1.0")
  @link(url: "https://specs.apollo.dev/join/v0.3", for: EXECUTION)
{
  query: Query
}

# directive definitions of @join__enumValue, @join__field, @join__graph, @join__implements,
# @join__type (with key, extension, resolvable, isInterfaceObject), @join__unionMember and @link,
# scalars join__FieldSet and link__Import, enum link__Purpose { SECURITY EXECUTION }

enum join__Graph {
  ACCOUNTS @join__graph(name: "accounts", url: "http://spike27-accounts:8080/graphql")
  REVIEWS @join__graph(name: "reviews", url: "http://spike27-reviews:8080/graphql")
}

type Query @join__type(graph: ACCOUNTS) @join__type(graph: REVIEWS) {
  user(id: ID!): User @join__field(graph: ACCOUNTS)
  topUsers: [User!]! @join__field(graph: ACCOUNTS)
}

type User @join__type(graph: ACCOUNTS, key: "id") @join__type(graph: REVIEWS, key: "id") {
  id: ID!
  name: String! @join__field(graph: ACCOUNTS)
  reviews: [Review!]! @join__field(graph: REVIEWS)
}

type Review @join__type(graph: REVIEWS) {
  id: ID!
  body: String!
}
```

The client request to `POST /graphql` on the router:

```json
{"query":"query Q($id: ID!) { user(id: $id) { id name reviews { id body } } }","variables":{"id":"1"}}
```

The subgraph requests that Hive Router sent, as the stubs logged them (headers shortened to the propagated ones):

```text
[accounts] POST /graphql headers={"authorization": "Bearer spike-test-token", "x-request-id": "spike27-hr-1"} body={"query": "query($id:ID!){user(id: $id){__typename id name}}", "variables": {"id": "1"}}
[reviews]  POST /graphql headers={"authorization": "Bearer spike-test-token", "x-request-id": "spike27-hr-1"} body={"query": "query($representations:[_Any!]!){_entities(representations: $representations){...on User{reviews{id body}}}}", "variables": {"representations": [{"__typename": "User", "id": "1"}]}}
```

The response, `200`, with `name` from `accounts` and `reviews` from `reviews`:

```json
{"data":{"user":{"id":"1","name":"Ada","reviews":[{"id":"r1","body":"great"}]}}}
```

The router planned the entity fetch from the `key: "id"` of both `@join__type` directives and resolved `User.reviews` through `_entities`; it dropped the operation name from the subgraph documents and never sent `_service { sdl }` to a subgraph. Hive Gateway executed the same supergraph and the same query with the same result (see "Hive Gateway").

UNVERIFIED: `@join__type(..., resolvable: false)`, `@shareable` fields resolved by two subgraphs, `@join__implements`, `@join__unionMember`, mutations and subscriptions were not exercised.

## Benchmark

### Method

- **Topology.** k6 → Hive Router → two subgraph stubs, all on one throwaway Docker network, without the gateway: the sidecar hop that the gateway adds in front of the router is a loopback call and is not part of the measurement. The router ran from the pinned image with the configuration above (file source, `poll_interval: 1s`, `workers: container`, the two `propagate` rules, default JSON request log at `INFO`); every request carried `Authorization` and `x-request-id`, so header propagation was on the measured path.
- **Subgraph stubs.** Two nginx containers (`nginx@sha256:5616878291a2eed594aee8db4dade5878cf7edcb475e59193904b198d9b830de`, 2 workers, access log off) answered every `POST` with a fixed pre-serialized body from memory (`return 200 '<json>'`): `accounts` the list of users, `reviews` the matching `_entities` list. The work per stub request is constant, so the router is the component under load. The supergraph was the one of the previous section.
- **CPU placement.** The router ran with `--cpus=1` or `--cpus=2` inside the CPU set 0, 1, 4 and 5 (two physical cores); k6 and both stubs shared the CPU set 2, 3, 6 and 7 (the other two physical cores). With `workers: container` the router started 1 or 2 workers.
- **Load.** k6 from the repository's pinned image (`grafana/k6:2.3.0@sha256:2dd4756ec6e14e62778916e1eb850108e4b499304c02df56760fa0bdb0fba0b8`). Each run: 15 s warm-up, 5 s pause, 60 s measured phase with the same executor. "500 rps" is `constant-arrival-rate` at 500 iterations per second; "max" is `constant-vus` with 64 virtual users without think time (closed loop), whose request rate is the router's saturation throughput. A response counts as failed unless it is `200`, has no `errors` member and contains the last item of the list.
- **Measurements.** Latency percentiles are k6's `http_req_duration` of the measured phase. CPU % is the router container's cgroup `cpu.stat` `usage_usec` over the measured phase (100 % = one CPU). Memory is the container's cgroup `memory.current` after the supergraph was loaded and before any request (idle) and `memory.peak` over the whole run (peak); both include the kernel memory charged to the container. Every run started a fresh router container.
- **Direct baseline.** For the added latency, k6 called the stubs directly at the same 500 iterations per second with the subgraph documents the router sends: one `POST` to `accounts` for (a), and for (b) and (c) a `POST` to `accounts` followed by a `POST` to `reviews` with the 10 or 100 representations, timed together as one iteration.
- **Order.** Per scenario: direct baseline run 1, router 1 CPU (500 rps, then max), router 2 CPU (500 rps, then max); then direct baseline run 2, router 2 CPU, router 1 CPU. The two runs alternate the order to expose noise.
- **Failed requests.** Every 500-rps run lost 0 to 4 requests (at most 0.01 %) with `EOF`, all at the first second of the measured phase. The 5 s pause between warm-up and measured phase equals the router's default idle keep-alive (`traffic_shaping.router.keep_alive`, 5 s, router source `traffic_shaping.rs`): the router closed the idle connections and k6 reused some of them. The max runs had no pause-sized idle connections and no failures. The router logged no `ERROR` line in any run.

### Scenario (a) one root field from one subgraph (`{ topUsers { id name } }`, 10 items, 0.5 KB from `accounts`)

| Router CPU | Load | Run | Requests/s | p50 ms | p95 ms | p99 ms | Failed % | CPU % | Idle MiB | Peak MiB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 500 rps | 1 | 500 | 0.75 | 3.46 | 5.76 | 0.01 | 23 | 8.4 | 17.5 |
| 1 | 500 rps | 2 | 500 | 0.34 | 0.66 | 1.65 | 0.00 | 13 | 8.4 | 17.4 |
| 1 | max, 64 VUs | 1 | 6275 | 7.79 | 23.55 | 38.09 | 0.00 | 86 | 8.4 | 16.8 |
| 1 | max, 64 VUs | 2 | 9222 | 5.34 | 20.63 | 27.40 | 0.00 | 98 | 8.4 | 16.7 |
| 2 | 500 rps | 1 | 500 | 0.37 | 0.67 | 1.79 | 0.00 | 14 | 8.6 | 18.6 |
| 2 | 500 rps | 2 | 500 | 0.34 | 0.58 | 1.24 | 0.01 | 13 | 8.7 | 18.5 |
| 2 | max, 64 VUs | 1 | 12149 | 4.28 | 11.25 | 18.65 | 0.00 | 172 | 8.7 | 19.0 |
| 2 | max, 64 VUs | 2 | 12353 | 4.19 | 11.05 | 18.87 | 0.00 | 173 | 8.7 | 17.7 |

### Scenario (b) one entity hop over a list of 10 (`{ topUsers { id name reviews { id body } } }`, 0.5 KB from `accounts` and 0.7 KB from `reviews`)

| Router CPU | Load | Run | Requests/s | p50 ms | p95 ms | p99 ms | Failed % | CPU % | Idle MiB | Peak MiB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 500 rps | 1 | 500 | 0.47 | 0.97 | 2.67 | 0.01 | 18 | 8.4 | 17.6 |
| 1 | 500 rps | 2 | 500 | 0.90 | 4.02 | 6.27 | 0.00 | 28 | 8.4 | 17.9 |
| 1 | max, 64 VUs | 1 | 6953 | 7.55 | 21.32 | 25.26 | 0.00 | 99 | 8.4 | 16.7 |
| 1 | max, 64 VUs | 2 | 6609 | 8.06 | 21.00 | 27.38 | 0.00 | 97 | 8.4 | 17.7 |
| 2 | 500 rps | 1 | 500 | 0.58 | 2.38 | 4.59 | 0.00 | 23 | 8.7 | 18.9 |
| 2 | 500 rps | 2 | 500 | 0.77 | 2.82 | 4.87 | 0.00 | 28 | 8.6 | 18.8 |
| 2 | max, 64 VUs | 1 | 10860 | 5.04 | 11.35 | 18.91 | 0.00 | 178 | 8.7 | 18.9 |
| 2 | max, 64 VUs | 2 | 7520 | 6.68 | 18.06 | 28.94 | 0.00 | 143 | 8.7 | 20.9 |

### Scenario (c) one entity hop over a list of 100 (same query, 100 items, 4.9 KB from `accounts` and 7.4 KB from `reviews`)

| Router CPU | Load | Run | Requests/s | p50 ms | p95 ms | p99 ms | Failed % | CPU % | Idle MiB | Peak MiB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 500 rps | 1 | 500 | 2.77 | 6.28 | 10.06 | 0.01 | 51 | 10.7 | 20.6 |
| 1 | 500 rps | 2 | 500 | 0.95 | 2.61 | 5.07 | 0.00 | 37 | 8.4 | 18.0 |
| 1 | max, 64 VUs | 1 | 2252 | 28.24 | 44.95 | 58.99 | 0.00 | 98 | 8.4 | 19.5 |
| 1 | max, 64 VUs | 2 | 1760 | 36.23 | 55.30 | 75.74 | 0.00 | 96 | 8.4 | 19.5 |
| 2 | 500 rps | 1 | 500 | 2.86 | 6.50 | 11.34 | 0.01 | 55 | 11.0 | 23.0 |
| 2 | 500 rps | 2 | 500 | 0.87 | 2.90 | 5.25 | 0.00 | 37 | 10.9 | 21.0 |
| 2 | max, 64 VUs | 1 | 2212 | 25.65 | 51.90 | 77.07 | 0.00 | 125 | 8.7 | 20.3 |
| 2 | max, 64 VUs | 2 | 3227 | 17.26 | 35.94 | 50.16 | 0.00 | 165 | 8.9 | 20.5 |

### Added latency at 500 rps

| Scenario | Run | Direct p50 / p99 ms | Router 1 CPU p50 / p99 ms | Router 2 CPU p50 / p99 ms | Added p50 ms (1 CPU / 2 CPU) |
| --- | --- | --- | --- | --- | --- |
| a | 1 | 0.22 / 1.16 | 0.75 / 5.76 | 0.37 / 1.79 | 0.53 / 0.15 |
| a | 2 | 0.17 / 0.49 | 0.34 / 1.65 | 0.34 / 1.24 | 0.17 / 0.17 |
| b | 1 | 0.72 / 7.02 | 0.47 / 2.67 | 0.58 / 4.59 | -0.25 / -0.14 |
| b | 2 | 0.50 / 4.33 | 0.90 / 6.27 | 0.77 / 4.87 | 0.40 / 0.26 |
| c | 1 | 0.78 / 6.24 | 2.77 / 10.06 | 2.86 / 11.34 | 1.99 / 2.08 |
| c | 2 | 0.54 / 4.59 | 0.95 / 5.07 | 0.87 / 5.25 | 0.41 / 0.33 |

### Caveats

- The host was shared: other compose projects and builds ran at the same time (load average between 4 and 17 during the runs), so the two runs of one configuration differ by up to 3x at p50 and by up to 47 % in maximum throughput. The figures are a lower bound of what the router does on a dedicated node, not gate values.
- k6 and the stubs shared two physical cores. In the 2-CPU max runs the router used 125 % to 178 % of its 200 %, so part of those runs was limited by the load generator, not by the router.
- The supergraph has two subgraphs and four types; the query plans are cached after the first request. A production supergraph with many subgraphs needs more memory for its schema and plan cache than the idle figures show (UNVERIFIED).

## Recommendation

Hive Router fits the sidecar design and the issue's quality goals:

- **Performance.** One router CPU served 6,275 to 9,222 requests per second for a single-subgraph query, 6,609 to 6,953 for an entity hop over 10 items and 1,760 to 2,252 for an entity hop over 100 items, without a failed request; two CPUs served up to 12,353, 10,860 and 3,227. At 500 requests per second the router added at most 0.53 ms at p50 for the small queries and 0.33 to 2.08 ms for the 100-item entity hop over calling the subgraphs directly (one run of (b) was faster through the router than direct, which shows the noise of the host), and it used 13 % to 55 % of one CPU.
- **Memory.** 8.4 to 11.0 MiB idle and 16.7 to 23.0 MiB at the peak of every run, including saturation.
- **Licence.** MIT, on the `deny.toml` allow-list.
- **Format.** It executed the hand-written standard `join` v0.3 supergraph unchanged, so IAM's Rust composition can target the standard format.
- **Reliability.** An atomically replaced supergraph file is served within one poll interval, and an invalid or deleted file never replaces the last good supergraph.

Sidecar settings recommended for ADR 0034 and the compose and deployment stories:

| Setting | Value | Reason |
| --- | --- | --- |
| Image | `ghcr.io/graphql-hive/router:0.3.25@sha256:47fdbbf138595958e7a785c94e15356bd95b8082f16d3d95c5a764afd5639014` | pinned by digest; scan with `make image-scan IMAGE_TO_SCAN=<image>` before use |
| Supergraph | `source: file`, `path` on a volume shared with the gateway (`emptyDir` in a pod, a named volume in compose), `poll_interval: 1s`; the gateway writes a temporary file in the same directory and renames it | reload within about 1 s; rename makes the swap atomic |
| Start | the gateway (or an init step) writes a placeholder file before the router starts, or the router restarts until the file exists | a missing file at start exits the router; an invalid placeholder keeps it up and unready |
| Probes | liveness `GET /health`, readiness `GET /readiness` of the router included in the replica's readiness | readiness is `503` until a supergraph is loaded |
| Workers | `http.workers: container` | the default counts every node CPU and oversubscribes under a CPU limit |
| Keep-alive | `traffic_shaping.router.keep_alive` above the idle timeout of the gateway's connection pool to the router (for example 75 s against a 60 s pool idle timeout) | the default 5 s closed idle connections that the client then reused (`EOF` in the runs) |
| Headers | `headers.all.request` `propagate` rules for `authorization`, `x-request-id` and each `x-iam-*` header by name | nothing else is forwarded |
| CPU | request 250m, limit 1 CPU per replica; scale out with gateway replicas | 500 rps used 13 % to 55 % of a CPU; 1 CPU saturated at 1,760 to 9,222 rps depending on the query |
| Memory | request 32 MiB, limit 128 MiB per replica | measured peak 23 MiB with a 4-type supergraph; the limit leaves room for a larger supergraph and plan cache (to be re-measured with the real supergraph) |
| Security | run as a non-root user with a read-only root file system and no capabilities | the image defaults to root; a run with `--user 65532:65532 --read-only --cap-drop ALL --memory=64m` loaded the supergraph and answered readiness `200` |

Horizontal scaling is per gateway replica: every replica has its own router reading its own copy of the supergraph, so routers share no state and need no coordination; a replica whose router has no supergraph is taken out of rotation by its readiness probe. Cosmo Router (Apache-2.0) stays the fallback only if Hive Router fails a later gate (image scan or a supergraph feature); its supergraph input was not verified.

## Hive Gateway (rejected candidate)

Hive Gateway was verified first, before the owner chose Hive Router. Its facts stay recorded for ADR 0034's comparison.

| Item | Value | Source |
| --- | --- | --- |
| Image | `ghcr.io/graphql-hive/gateway:3.0.1@sha256:e0814a0d22de388422d9589a092a5087f36087b5f818434290f2f6151d8f67e6` (release `hive-gateway@3.0.1`, 2026-12-02); amd64 `sha256:dcf73769ade5e35d84557a04c17efe963fda1faa096218779563fd7984191c9a`, arm64 `sha256:ed2adeea8c501f4275df6311a1ae6c6a39cce8ddceb097748583606926dba1a1` | `docker buildx imagetools inspect`, `docker pull` |
| Licence | `MIT` in the OCI index annotation `org.opencontainers.image.licenses`; the image configuration has no labels (`Labels: null`); repository SPDX `MIT` | `docker buildx imagetools inspect --raw`, GitHub licence API |
| Runtime | Node.js 26.14.0, user `node`, entrypoint `dumb-init node bin.mjs`, default port 4000 | image configuration |
| Supergraph from a URL | `supergraph <url> --polling 10s`; default and minimum interval 10 s (`--polling 5s` refused: `polling interval duration too short 5000, use at least 10 seconds`) | `--help`, runs |
| Polling | lazy: the first request after the interval triggers the fetch and is still served with the old supergraph; plain `GET` without `If-None-Match` or `Authorization`; a failed or invalid poll keeps the last good supergraph | runs |
| No supergraph at start | exit 1 after one attempt; a `404` body is parsed as SDL (`Syntax Error: Unexpected Name "no"`); an unreachable host logs `Failed to load Supergraph` | runs |
| Configuration file | `gateway.config.mjs` (a file named `gateway.mjs`, listed by `--help`, was not loaded) | runs |
| Header propagation | `propagateHeaders.fromClientToSubgraphs` returning `authorization` and `x-request-id`, plus `requestId: { trustHeader: true }`; without `trustHeader` the gateway replaced the client's `x-request-id` with its own UUID | runs, bundled source |
| `join` v0.3 supergraph | accepted; the query above returned data from both subgraphs | run |

## Other routers: pins and licences only

The owner's first change of scope asked for a comparison of five routers. It was narrowed to Hive Router before those benchmarks ran; the images below were pinned and their licences read, nothing else was measured.

| Router | Image and digest | Licence (source) |
| --- | --- | --- |
| Apollo Router | `ghcr.io/apollographql/router:v2.19.2@sha256:b5462bcc7984f29c9a9892cbba8ce066319562c53bdfb538e08eea8ea21521b5` | Elastic License 2.0: no licence label in the image (labels name only the authors and the source); the repository's licence file states "Source code in this repository is covered by the Elastic License 2.0" and the GitHub licence API reports `NOASSERTION` |
| Grafbase Gateway | `ghcr.io/grafbase/gateway:0.53.5@sha256:e951f8b719c1a01ff4f5efc47e199bb7a5e5613d20483de58b7c18a859161e47` (release 2026-05-11) | `MPL-2.0` (image label `org.opencontainers.image.licenses`, `license` of the crate `grafbase-gateway`) |
| WunderGraph Cosmo Router | `ghcr.io/wundergraph/cosmo/router:0.381.3@sha256:d0ef7abef28c05d1e008ee867c254d2b419f64283418d2c04fb23b7daae116aa` | `Apache-2.0` (image label and index annotation, repository SPDX) |

UNVERIFIED: whether Cosmo Router can load a plain `join` v0.3 supergraph (`research.md` believes it needs a `wgc` execution configuration) was not run; it stays a possible fallback only.

## async-graphql federation export

A throwaway binary crate depended on `async-graphql = "=7.2.1"` with `default-features = false, features = ["uuid"]` (the features of the workspace) and used a copy of the workspace's `Cargo.lock`. It was built and run in the compose `app` container from a git-ignored directory under `target/`, offline, and the directory was removed afterwards. The schema:

```rust
#[derive(SimpleObject)]
#[graphql(shareable)]
struct Service { id: ID, name: String }

#[derive(SimpleObject)]
#[graphql(unresolvable = "id")]
struct Account { id: ID }

#[Object]
impl Query {
    async fn service(&self, id: ID) -> Service { /* ... */ }
    async fn owner(&self) -> Account { /* ... */ }
    #[graphql(entity)]
    async fn find_service_by_id(&self, id: ID) -> Service { /* ... */ }
}

let schema = Schema::build(Query, EmptyMutation, EmptySubscription).enable_federation().finish();
```

`schema.sdl_with_options(SDLExportOptions::new().federation())` printed, apart from the doc comments and the `@include` and `@skip` definitions:

```graphql
type Account @key(fields: "id", resolvable: false) {
    id: ID!
}

type Query {
    service(id: ID!): Service!
    owner: Account!
}

type Service @key(fields: "id") @shareable {
    id: ID!
    name: String!
}

extend schema @link(
    url: "https://specs.apollo.dev/federation/v2.5",
    import: ["@key", "@tag", "@shareable", "@inaccessible", "@override", "@external", "@provides", "@requires", "@composeDirective", "@interfaceObject", "@requiresScopes"]
)
```

Findings:

- **`@link`.** The export ends with `extend schema @link(` over several lines (indented with tabs, shown here with spaces), after every type and directive definition, with the URL `https://specs.apollo.dev/federation/v2.5` and a fixed import list of eleven directives. The list is printed whatever the schema uses (`@requiresScopes`, `@interfaceObject`, `@override` and the others appear although no type uses them), so a composer that refuses unsupported federation directives must refuse their use on a type or field, not their presence in the `@link` import. No `schema { ... }` block is printed in the federation form.
- **Directive forms.** `@key(fields: "id")` and `@shareable` are printed after the type name, in that order; `@key` takes the field set as a string. No federation directive definitions (`directive @key ...`) are printed; the imports stand for them.
- **`resolvable: false`.** Supported: `#[graphql(unresolvable = "id")]` on a `SimpleObject` prints `@key(fields: "id", resolvable: false)`. The printer writes `, resolvable: false` only when the key is not resolvable (`export_sdl.rs` of async-graphql 7.2.1, line 463-464), and the derive attribute is `rename = "unresolvable"` of `resolvability` (`args.rs` of async-graphql-derive 7.2.1, line 282).
- **`_service { sdl }`.** Executing `{ _service { sdl } }` on the schema returned the same text as `sdl_with_options(SDLExportOptions::new().federation())`, without errors.
- **Plain `sdl()`.** Without the federation option the export prints `_service: _Service!`, `_entities(representations: [_Any!]!): [_Entity]!`, `scalar _Any`, `type _Service { sdl: String }` and `union _Entity = Service`, and no federation directive. `_Entity` holds only the type with an entity resolver (`Service`), not the unresolvable `Account`.
- **Features.** `enable_federation()`, `SDLExportOptions::federation()` and the `shareable`, `unresolvable` and `entity` attributes compiled with the workspace's `default-features = false, features = ["uuid"]`; no extra cargo feature is needed.

## UNVERIFIED

- The image scan of the pinned Hive Router image (`make image-scan IMAGE_TO_SCAN=<image>`).
- `resolvable: false`, `@shareable`, interfaces, unions, mutations and subscriptions in a supergraph executed by the router; the linux/arm64 image.
- The `hive` HTTP supergraph source against a gateway endpoint; header rules other than `propagate` with `named`.
- Benchmarks of Apollo Router, Grafbase Gateway, Cosmo Router and Hive Gateway, and Cosmo Router's support for a plain `join` v0.3 supergraph.
- Benchmark figures on dedicated hardware or in CI; the figures above come from a shared development host.
