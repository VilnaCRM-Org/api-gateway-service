# Research: run api-gateway-service on Kubernetes (issue #29)

Scope: the gateway's part of the Kubernetes-native migration of `specs/issue-307-k8s-native-platform/` in VilnaCRM-Org/bootstrap-infrastructure#311 (strategy v1.0, approved 2026-12-06). This repository owns epic E16 and contributes the gateway slices of E5 (Kafka and Valkey platform contracts), E25 (direct session-mode PostgreSQL connection) and E26 (edge spike). The stage ran in the main session; every claim below was read from the code at commit `8342051` (`main` after pull request 25).

## 1. What the org plan asks of this repository

Org stories S16.1 to S16.12 (37 engineer-days), FR-21, FR-49, FR-57, FR-73, NFR-5, NFR-21, plus FR-19, FR-25, FR-29 to FR-34 and FR-14 where the gateway is the consumer. The plan says the gateway "probably never deployed": plain Kubernetes YAML exercised on kind only, platform YAML for Strimzi, Valkey, Loki and Alloy, SQS inherited from the template.

## 2. Current state, from the code

### 2.1 Shape of the workspace

- One image, two run modes (ADR 0015): `service gateway` is the data plane (no PostgreSQL pool), `service serve` is `iam-control` (management API, outbox relay, user-events consumer, maintenance tasks). Other commands: `migrate`, `iam-bootstrap`, `drain`, `healthcheck`, `check-config`, `export`.
- Crates: `crates/authorization/iam/{domain,application,infrastructure}`, `crates/internal/health-check/*`, `crates/company-subdomain/some-module/*`, `crates/shared/*`, composition root `crates/service`, `tests/e2e`, `tests/support`, `xtask`.
- 24 migrations (48 files) in `migrations/`. Almost all are additive; `20261128155505_add_fence_counts_to_iam_change_receipts.up.sql` drops and re-adds a CHECK constraint in one migration, so an additive-only check needs a documented escape hatch (S16.8).
- Toolchain 1.99.1, edition 2024, distroless `base-nossl` prod image, TLS through rustls (`aws-lc-rs`), allocator mimalloc.

### 2.2 SQS and AWS (story S16.1)

- Workspace dependencies `aws-config` and `aws-sdk-sqs` (root `Cargo.toml`), used by `crates/shared/infrastructure/src/messaging.rs` (`SqsSettings`, `sqs_client`) and `crates/internal/health-check/infrastructure/src/probe/sqs.rs` (`SqsProbe`).
- `crates/service/src/cli.rs` declares `AWS_REGION`, `AWS_ENDPOINT_URL_SQS`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `SQS_CONNECT_TIMEOUT`, `SQS_OPERATION_TIMEOUT`, `SQS_MAX_ATTEMPTS`; `config.rs` makes `AWS_REGION` required (collector at line 1637) and has the cross-field rules `HEALTH_PROBE_TIMEOUT >= SQS_OPERATION_TIMEOUT` and the key-pair rule; `bootstrap.rs` `probes()` wires `SqsProbe` beside PostgreSQL, cache, Kafka and the access-log store, so `GET /api/health` and the iam-control readiness probe depend on it.
- Tests that name SQS: `config/tests.rs`, `cli/tests.rs`, `bootstrap/tests.rs`, `http/router/tests.rs`, the `service` integration tests (`check_config`, `bootstrap`, `panic`, `configuration`, `support`, `serve`), the health-check and shared-infrastructure integration tests, `tests/e2e/world.rs`.
- Environment: `.env` (`AWS_ENDPOINT_URL_SQS`), `docker-compose.yml` (LocalStack with `SERVICES: sqs`, `awslocal sqs list-queues` health check), `docker-compose.override.yml`, `docker-compose.prod.yml` (`AWS_REGION` required), deploy manifests (`AWS_REGION` from ConfigMap `iam-fleet` in `control-deployment.yaml` and `job-iam-bootstrap.yaml`), `workspace.dsl` (container `messageBroker` "Amazon SQS" and its relationships), `docs/environment.md`.
- Protected files that name the AWS crates: `architecture.toml` (infrastructure `external`, `forbidden_transitive` of the application layer, `dev_external` `aws-smithy-mocks`). `deny.toml` has no AWS ban today. `aws-lc-rs` (rustls, `jsonwebtoken`, `krafka`) and `aws-lc-sys` are the TLS and token cryptography provider, not the AWS SDK, so the ban names the SDK family and leaves them allowed.
- `make aws-load-tests` (EC2 temporary load-generator instance, `tests/Load/aws-execute-load-tests.sh`, `AWS_CLI_IMAGE` pinned in protected `make/tool-versions.mk`) is a developer tool, not runtime. LocalStack also serves `ec2,s3,iam,sts` for its local mode.
- The template `VilnaCRM-Org/rust-service-template` still carries SQS; the org plan allows "template first, then template-sync, or directly".

> Assumption: S16.1 removes SQS directly in this repository. The gateway already diverged from the template by about 200 commits, so a template-sync pull request would conflict whichever side lands first; the template removal is tracked by its own epic and reconciled by the next sync.

> Assumption: `make aws-load-tests` stays (AWS is still used for EC2 and S3 by the org plan); only the default dependency chain stops starting LocalStack.

### 2.3 TLS listener and PROXY protocol v2 (stories S16.5, S16.6, S16.11)

This is the largest difference between the org plan and the code: the two "gateway features" that the org plan lists as P2 entry items already exist.

- `crates/service/src/command/gateway.rs` binds five listeners (public `GATEWAY_LISTEN` 8443, east-west `GATEWAY_MESH_LISTEN` 8444, internal 9090, decision 9091, probe 9092). The public and east-west listeners share one rustls `ServerConfig` with TLS 1.2 and 1.3 and ALPN `h2`, `http/1.1`.
- Certificates: `bootstrap/gateway/listener.rs` has `ReloadableCertificate` (a `ResolvesServerCert` over an `ArcSwap`) and `watch_files`, which re-reads `GATEWAY_TLS_CERT_FILE` and `GATEWAY_TLS_KEY_FILE` every `RELOAD_INTERVAL` (1 s), parses the pair and swaps it in; a pair that fails to parse is logged and the old certificate stays (`Checked::Rejected`, `Checked::Unreadable`). Outside `dev` and `test` the files are required.
- PROXY protocol: `bootstrap/gateway/edge/proxy.rs` accepts only the binary v2 header, handles `LOCAL` (keeps the socket address) and `PROXY` for TCP over IPv4 and IPv6, reads it before the TLS handshake, bounds the payload at 1,024 bytes; with `GATEWAY_PROXY_PROTOCOL=true` a connection without a header is closed (`log_proxy_refused`). The real address feeds `X-Forwarded-For`, the access record and the per-address connection limits of `EdgeLimits` (64 per address).
- There is no list of trusted sources for the header: any peer that can reach port 8443 can claim any client address. On EKS the NLB and the network policy were the guard.
- The unknown: how the P0-chosen edge (agentgateway first, org E26) behaves toward this code: whether it sends a v2 header on a TLSRoute passthrough, whether its TCP health check sends one, and its idle timeout against the stream heartbeat.

### 2.4 ADR 0028 and the "no proxy on the hot path" invariant

`docs/adr/0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md` already accepts an L4 hop: the public Service is an NLB that forwards plain TCP with Proxy Protocol v2 and TLS ends in the pod. The phrase "hot path" occurs once, in the rejected-alternatives row: "An ALB or an ingress controller in front of the gateway: it would sit on the hot path, and the route table is IAM state". The org plan reads the invariant as "no TLS-terminating proxy" (ADR-5 and research G-5 of the org bundle). The amendment therefore has to (a) say that precisely, (b) replace the NLB by the edge's TLSRoute passthrough, (c) change the single-AZ and sizing decisions, and (d) cite the measurement of the extra L4 hop. The ADR also assumes things that stop being true: three zones (`minDomains: 3`, `READINESS_AZ_FLOOR` over zones), node pool `vilnacrm.io/node-pool=iam-gateway`, 6 to 9 pods at 1 CPU and 2 GiB, termination grace 90 s, NLB deregistration delay 120 s, a Bats suite as the invariant test.

### 2.5 Deploy artefacts today

`deploy/kubernetes/` (18 plain YAML files, namespace `iam`), `deploy/platform/{alloy,loki,strimzi,valkey}`, and two protected Bats suites: `tests/CLI/bats/deploy-manifests.bats` (28 tests, the ADR 0028 invariants) and `deploy-platform.bats` (27 tests). `features/iam_route_configurations.feature` reads `deploy/kubernetes/routes/user-service.json`. The gateway image is referenced as `ghcr.io/vilnacrm-org/api-gateway-service:0.1.0`; no workflow publishes it (`release.yml` only runs cocogitto: version, tag, changelog).

- Gateway Deployment: ports 8443, 8444, 9090, 9091, 9092; probes on 9092 (`/internal/startup`, `/internal/ready`, `/ping`); preStop `exec /app/service drain`; grace 90 s; no CPU limit; memory request equals limit (2 GiB); `TOKIO_WORKER_THREADS=2`; fleet label `app.kubernetes.io/part-of=iam-gateway`; HPA 6 to 9; PDB `maxUnavailable: 1`.
- Control Deployment (`iam-control`): 2 replicas, probes on 8081 (`/api/health` for startup and readiness, `/ping` for liveness).
- Jobs `iam-migrate` and `iam-bootstrap` (`--admin-user 0000...`, `--iam-host iam.example.test`).
- Network policies including 8444 from "microservice namespaces"; RBAC read-only (EndpointSlices in `iam` and the upstream namespaces, pods in `iam`), nothing cluster-wide.
- Platform YAML carries topics and users that the gateway needs: `iam.policy.state.v1` (compact, 1 partition, RF 3, min ISR 2), `iam.events.v1` (delete, 7 days), `KafkaUser` entries `iam-control` (also transactional id `iam-relay`, group `iam-control-user-events`, read of `user.events.v1`), `iam-gateway`, `iam-gateway-bootstrap` (with a byte-rate quota), `iam-control-probe`, and a `notification-service` user (reads `iam.events.v1`, owns `notifications`).

### 2.6 Kafka, Valkey and the configuration gates (E5 slices)

- Kafka client: krafka, SASL SCRAM-SHA-256 or -512 over TLS, `KAFKA_CA_FILE`. `KAFKA_CONFIG_GATES` is `enforce` or `relaxed`; `relaxed` is refused when `APP_ENV=prod` (`config.rs`, `kafka_environment_rules`). `enforce` (FR-72 of issue #8) requires replication factor 3, `min.insync.replicas` 2 and the ACL checks on the state topic. The org plan runs one broker with RF 1 and min ISR 1 in both environments (FR-30), and the gateway runs with `APP_ENV=prod` on k3s. Result: the gateway would never become ready on the platform as designed. See gap G-B.
- State is rebuildable: the policy state topic is produced from the PostgreSQL outbox by the fenced relay, so a lost topic is republished (`docs/operations.md`, "Resync the policy state"); this is what makes RF 1 acceptable for the gateway and matches FR-33 (outbox replay).
- Valkey: `RATE_LIMIT_STORE_URL` (plain, `rediss://`, Sentinel variants), keys already written as `rl:{policy_id}:{key_hash}` (`valkey_rate_limit_store.rs`), GCRA Lua scripts, store timeout 1 to 50 ms, breaker and conservative local limit on outage (ADR 0027). The org `rl:` ACL prefix fits; the ACL user needs scripting commands.
- Topic names `iam.policy.state.v1`, `iam.events.v1` follow `<context>.<stream>.v<major>`; the consumer reads `user.events.v1` with dead letters kept in PostgreSQL, not in a `.dlq` topic.

### 2.7 PostgreSQL

`DATABASE_URL` pool (warm floor 6, lazy, statement timeout), `DATABASE_LISTEN_URL` for the relay's `LISTEN iam_outbox`, an advisory-lock lease for relay leadership (sticky lease, #23), the chain-head row lock of the security audit log. All three need a session that lives across statements, which a transaction-mode PgBouncer would break silently. Only `iam-control` opens a pool; `service gateway` never does.

### 2.8 Observability

- Metrics: `GET /metrics` in the Prometheus text format on the gateway probe listener (9092) and on `iam-control` outside `/api` (catalogue of 27 metrics, `bootstrap/gateway/metrics/catalogue.rs`), including histograms `gateway_residence_seconds`, `upstream_rtt_seconds`, `rate_limit_store_latency_seconds`, `revocation_propagation_seconds`, `access_log_query_seconds`. No chart-side ServiceMonitor exists.
- Logs: JSON on stdout. The access record's audit lane is pushed by the gateway itself to `LOKI_PUSH_URL` (Loki push API, `X-Scope-OrgID`, labels `app,env,lane,decision,upstream`, structured metadata) and its acknowledgement drives the audit-or-deny rule (ADR 0019). `iam-control` reads access decisions back with LogQL `query_range` (`access_log_query/logql`, `GET /api/access-decisions`) and probes Loki's `/ready` (`AccessLogStoreProbe`, part of `/api/health`). Retention in the Loki manifests: 90 days for the access lane, 400 days for the audit lane.
- The org plan drops Loki and Alloy: VictoriaLogs (3 days prod, 2 days test) and Vector replace them. VictoriaLogs accepts the Loki push protocol but its query language is LogsQL, not LogQL. Gaps G-A1 and G-A2.

### 2.9 Management API credentials (S16.7)

The management API on `iam-control` validates RS256 access tokens issued by user-service (`JWT_PUBLIC_KEYS_FILE`, issuer, audience, `JWT_CALLER_AUDIENCE` and `JWT_SERVICE_TOKEN_MAX_LIFETIME` for `ROLE_SERVICE` callers; ADR 0016 forbids persistence or liveness calls on the data-plane token path). `iam-control` already has a hand-written Kubernetes client (`iam_infrastructure::kubernetes`: pods list for Sync-Fence, EndpointSlice watch) that reads the in-cluster token and CA. A projected ServiceAccount token is a different JWT (issuer = the cluster, signed by the API server): accepting it is new code. Routes are applied through `PUT /api/route-configurations/{host}` and the seeded set is repaired by `service iam-bootstrap --repair-routes --iam-host <host>`.

### 2.10 `iam-bootstrap` is not idempotent

`service iam-bootstrap --admin-user <uuid>` exits 1 when an active administrator assignment already exists (`command/iam_bootstrap.rs` header comment). The org plan needs an always-enabled hook that does nothing on a repeat run, with principals declared in values; the command has `--admin-user`, `--admin-service`, `--iam-host`, `--repair-routes` and no option that seeds declared service principals.

### 2.11 Drain and rollout

`service drain` calls `GET /internal/drain` on loopback; the pod flips readiness at once and answers after `DRAIN_PROPAGATION_DELAY` (default 45 s, `.env` 5 s); `SHUTDOWN_GRACE_PERIOD` for `gateway` is 20 s and streams close with 1001 jittered over 5 s. 45 + 20 + 5 = 70 s plus margin; the org requires at least 120 s so that endpoint removal and open passthrough connections drain.

## 3. Gaps between the org plan and the code

| Id | Gap | Where it bites | Proposed resolution |
| --- | --- | --- | --- |
| G-A1 | Access-decision store: the audit lane acknowledgement, the LogQL reader and the `/ready` probe assume Loki. VictoriaLogs speaks the Loki push protocol only. | `/api/access-decisions`, `/api/health` of `iam-control`, audit-or-deny | A LogsQL adapter behind the existing `AccessLogQuery` port and a VictoriaLogs readiness check, in S16.4 (ADR 0036) |
| G-A2 | Retention: Loki kept the audit lane 400 days, VictoriaLogs keeps 3 days (prod) and 2 days (test). | NFR-25 of issue #8 (ADR 0019) | Decision Q-2, auto-answered with option 1 (overridable); the 400-day evidence stays the PostgreSQL security audit log; options in `architecture.md` |
| G-B | `KAFKA_CONFIG_GATES=enforce` needs RF 3 and min ISR 2, mandatory in `prod`; the platform runs one broker. | Gateway readiness on k3s | A third gate level `single-broker` that accepts RF 1 and min ISR 1 only, keeps every other rule, allowed in `prod` only with an explicit value (ADR 0035), in S16.1 |
| G-C | `iam-bootstrap` exits 1 on a repeat run; no declared-principal seeding. | S16.8 hook | Idempotent exit 0 and `--principal` seeding, in S16.8 |
| G-D | No trusted-source list for the PROXY header. | S16.5, S16.11 | NetworkPolicy from the `edge` namespace only (primary guard) plus `GATEWAY_PROXY_TRUSTED_CIDRS` set to the cluster pod CIDR (edge pods have no CIDR of their own on k3s), in S16.5 |
| G-E | Mesh listener, namespace `iam`, 6 to 9 pods, 2 GiB per pod do not fit the single-AZ plan (the org memory table budgets 0.50 GB for the whole api-gateway service in prod, which covers both workloads, `iam-gateway` and `iam-control`, two replicas each). | S16.3, S16.4, S16.10 | Values from measurement; memory budget exception raised to the org plan if the measured RSS needs it (R27) |
| G-F | Chart defaults (`/ping` and `/api/health` probes, sleep preStop, metrics on the app port, one Service port) do not match the gateway (probe port 9092, exec preStop, metrics on 9092 and 8081, four listener ports). | S16.3, S7.2 of the org plan | Values overrides in the thin chart; any missing library switch goes to the org S7.2 as a finding |
| G-G | The cluster has no zone labels (k3s without a cloud provider), the gateway discovers its zone from EndpointSlice peers. | `UPSTREAM_ZONE_AWARE`, `READINESS_AZ_FLOOR` | `UPSTREAM_ZONE_AWARE=false`, `READINESS_AZ_FLOOR=1`, `GATEWAY_ZONE` unset |
| G-H | Service accounts of other namespaces: the gateway lists EndpointSlices in each upstream namespace with a Role created in that namespace. | New services onboarding | Library chart or a ClusterRole limited to `endpointslices` read, proposed to org S7.3 |

## 4. Protected files that this work touches

Listed in `protected-config.toml`: `architecture.toml`, `deny.toml`, `make/tool-versions.mk`, `make/gates.mk`, `.yamllint.yml`, `.prettierignore`, `.github/zizmor.yml`, `tests/CLI/bats/**` (so the two deploy Bats suites and any new make-target Bats), `scripts/check-docs.sh`, `scripts/check-invariants.sh`. Steering files `AGENTS.md`, `CLAUDE.md`, `.claude/**` are not edited by agents. Every such change is a request to a maintainer with the label `approved-config-change`; `architecture.md` section "Protected-change requests" lists them with their stories.

## 5. Risks

1. The L4 passthrough edge adds a hop and a new failure mode (edge pod loss drops every connection it carries); h2 connections pin to one gateway pod, so after a rollout of two pods the load may skew.
2. Single AZ, one node loss: RTO 5 to 15 minutes by the org plan; the gateway has two replicas on two nodes only in prod.
3. Memory: ADR 0028 sized 2 GiB per gateway pod; the org budget has 0.50 GB for the whole service (4 pods in prod).
4. Kafka RF 1 with the transactional relay: producer transactions need the broker's `transaction.state.log` settings to be single-broker compatible (org E27).
5. A projected-token verifier is new security-sensitive code; it needs an independent review.
6. Sequencing against org stories not yet merged (S7 library chart, S6 publish workflow, S26 edge ADR): the gateway stories that depend on them are written so that their repository-local part can land first.

## 6. Open questions (resolved as assumptions unless marked for the product owner)

- Q-1 (assumption) Mesh listener: dropped without replacement. Service-to-service calls go straight to the callee under NetworkPolicy (org ADR-17); the `ROLE_SERVICE` caller rule stays only for management-API callers on `iam-control`. To confirm with the owner of the removed east-west issues (#16 and #11 of this repository).
- Q-2 (auto-answered, overridable by the product owner) Audit lane retention on VictoriaLogs: option 1 of `architecture.md`, the platform retention; see `implementation-readiness.md`.
- Q-3 (assumption) Namespace becomes `api-gateway` (org section 3.5); Service names `iam-gateway`, `iam-control` and fleet labels stay, so `app.kubernetes.io/part-of=iam-gateway` keeps its meaning for Sync-Fence.
- Q-4 (assumption) Route files: `deploy/kubernetes/routes/user-service.json` belongs to user-service (E14); this repository keeps only a test fixture copy for `features/iam_route_configurations.feature`.
- Q-5 (assumption) Dead letters of `user.events.v1` stay in PostgreSQL (FR-32 describes retry and DLQ topics for consumers; recorded as a deviation to the org owner).
