# PRD: run api-gateway-service on Kubernetes (issue #29)

## Executive Summary

Move the gateway from its EKS-shaped deployment to the Kubernetes-native platform of `specs/issue-307-k8s-native-platform/` in VilnaCRM-Org/bootstrap-infrastructure#311: no AWS runtime dependency, a thin chart on the `vilna-service` library chart with Rollouts and git-driven hooks, the ADR 0028 safety properties kept as tests with single-AZ values, platform YAML and the mesh listener removed, TLS terminated in the pod behind the edge's TLSRoute passthrough with PROXY protocol v2 and certificate reload, route registration by projected ServiceAccount token, a zero-loss rolling restart, and capacity measured before exposure. The requirements below carry the prefix `GW-` and each names the org requirement it refines. Where the code already meets an org requirement (PROXY v2, certificate reload) the requirement becomes verification plus hardening, not new code.

## Functional Requirements

Each requirement is observable through the REST, GraphQL or probe behaviour of the service, a chart render, a workflow result or a named repository gate. Stories in `epics.md` name the gate by its `make.*` key.

### Runtime and configuration

- **GW-FR-1** (refines FR-57, NFR-24; issue scope 1) The gateway starts, reports ready and serves with no AWS variable set. `AWS_REGION`, `AWS_ENDPOINT_URL_SQS`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `SQS_CONNECT_TIMEOUT`, `SQS_OPERATION_TIMEOUT` and `SQS_MAX_ATTEMPTS` are not read, documented, defaulted or required; `GET /api/health` and the readiness of `iam-control` do not probe SQS; the contract snapshots are unchanged.
- **GW-FR-2** (refines FR-57) An AWS crate (`aws-*`) in the dependency tree of the `service` binary fails a gate: the allow-list of the architecture gate no longer names `aws-config` or `aws-sdk-sqs`, and the dependency policy bans the `aws-*` family.
- **GW-FR-3** (refines FR-57, NFR-24) The Kafka configuration gate has a third level, `single-broker`, selected by `KAFKA_CONFIG_GATES=single-broker`: replication factor 1 and `min.insync.replicas` 1 are accepted, every other rule of the state-topic configuration and the ACL checks still apply, and the level is accepted with `APP_ENV=prod` only when set explicitly. `enforce` keeps its meaning and stays the default. The policy state topic remains rebuildable from the PostgreSQL outbox.
- **GW-FR-4** (refines FR-57, FR-50) The access-decision store works on VictoriaLogs: the audit lane is pushed over the Loki-compatible push API and its acknowledgement still drives audit-or-deny; `GET /api/access-decisions` reads from the store; the store probe reports the store's readiness. The retention of the audit lane follows decision Q-2 (auto-answered with the recommended option 1: the platform retention, 3 days prod and 2 days test, overridable by the product owner); it is a chart value, never a silent default, and `ACCESS_LOG_QUERY_MAX_RANGE` never exceeds it. The 400-day evidence of NFR-25 of issue #8 stays the PostgreSQL security audit log (ADR 0019).

### Supply chain and chart

- **GW-FR-5** (refines FR-57, FR-35, FR-45, NFR-11) The repository adopts the bootstrap reusable workflows through thin `ci.yml`, `publish.yml` and `promote.yml`. A push to `main` publishes a multi-arch image (amd64, arm64) and the chart, signed and pinned by digest, and opens a release pull request that changes only `deploy/chart/release.yaml`. No manifest references the `0.1.0` tag or `:latest`. The existing cocogitto release job does not trigger a second publish.
- **GW-FR-6** (refines FR-57, FR-41, FR-45, NFR-28) `deploy/chart/` holds the thin chart on `vilna-service`: `Chart.yaml`, `values.yaml`, `values.schema.json`, `values-local.yaml`, `values-test.yaml`, `values-prod.yaml`, `release.yaml`, `templates/` and `tests/`. It renders the `iam-gateway` Rollout and the `iam-control` Rollout, their Services, the cert-manager Certificate, ServiceMonitors, PrometheusRule, NetworkPolicy, PodDisruptionBudgets, RBAC, the PreSync `service migrate` hook and the `iam-bootstrap` hook. `deploy/kubernetes/` is removed once the chart has parity.
- **GW-FR-7** (refines FR-57, FR-43) The ADR 0028 invariants are helm-unittest tests over the single-AZ values, which replace the Bats suite: prod renders 2 replicas and test 1; zone spread is gone and hostname spread uses `ScheduleAnyway` with no `minDomains`; `READINESS_AZ_FLOOR=1`; no node-pool selector or toleration; a CPU request and no CPU limit; memory request equal to the limit; `TOKIO_WORKER_THREADS` set; probes on port 9092 with the ADR settings; preStop is an exec of `service drain`; `terminationGracePeriodSeconds` is at least 120; `maxUnavailable: 0`; the fleet label is on both Rollouts and their pods; both planes read `FRESHNESS_HARD_BOUND` from one ConfigMap key; secrets are referenced and mounted, never rendered; RBAC is read-only and nothing is cluster-wide except the single TokenReview rule of GW-FR-14; container ports are 8443, 9090, 9091 and 9092 (no 8444). A values file with `minDomains: 3` makes the tests fail.
- **GW-FR-8** (refines FR-57, FR-29, NFR-13) The repository holds no Strimzi, Valkey, Loki or Alloy manifest. The gateway's topics (`iam.policy.state.v1`, `iam.events.v1`), users (`iam-control`, `iam-gateway`, `iam-gateway-bootstrap`, `iam-control-probe`), the transactional id `iam-relay`, the consumer group `iam-control-user-events` and the read ACL on `user.events.v1` are chart values for the `kafka-provision` Job. The `notification-service` principal of the old file is handed to its owner and not carried here.
- **GW-FR-9** (refines FR-57, NFR-13; issue scope 6) The mesh listener (`GATEWAY_MESH_LISTEN`, port 8444, Service `iam-gateway-mesh`) is removed from code, configuration, chart, documentation and the architecture model. The namespace NetworkPolicy denies everything and allows only listed flows: edge to 8443, observability to 9092 and 8081, the control plane and the gateway to each other on 9090, 9091 and 8081, the route-register Job pods of the service namespaces to 8081 of `iam-control`, the gateway to Kafka, Valkey, VictoriaLogs, the Kubernetes API, DNS and the upstream namespaces. A flow that is not listed is refused (k3d denial test).

### Edge, TLS and trust

- **GW-FR-10** (refines FR-21, FR-57) With `GATEWAY_PROXY_PROTOCOL=true` on the public listener: the client address in `X-Forwarded-For`, the access record and the per-address limits is the address of the PROXY v2 header (IPv4, IPv6, `LOCAL`), a connection without a valid header is closed, a header from a peer outside `GATEWAY_PROXY_TRUSTED_CIDRS` (on k3s the platform-published cluster pod CIDR, because edge pods have no CIDR of their own) is refused, and the NetworkPolicy, the primary guard, admits port 8443 only from the `edge` namespace.
- **GW-FR-11** (refines FR-21) The gateway serves the certificate that cert-manager issues for `api.<domain>`: the chart's Certificate and mounted Secret (no `subPath`), reloaded on renewal without a restart, new connections get the new certificate; a malformed or half-written pair keeps the old certificate and is visible as a counter and an alert; the files are required outside `dev` and `test` (already checked).
- **GW-FR-12** (refines FR-21, FR-57; issue exit criterion 2) On prod, a client calling `api.<domain>` receives the gateway's own certificate chain (not the edge's), the gateway's access record carries the client address, and a recorded check proves both; a missing PROXY v2 or reload blocks the P2 entry and selects the edge fallback ADR of the org plan.
- **GW-FR-13** (refines FR-49) The management API accepts a gateway-trusted projected ServiceAccount token (audience `iam-control`) validated by Kubernetes TokenReview and mapped to a service principal only when `system:serviceaccount:<namespace>:<name>` is on the allow-list declared in chart values; any other ServiceAccount, audience, expired or unbound token is refused with 401 or 403. Applying an unchanged route set is a no-op that creates no policy version. A SealedSecret-credential fallback is documented and off by default.
- **GW-FR-14** (refines FR-49, NFR-12, NFR-13) The only cluster-scoped right the gateway chart creates is `create` on `tokenreviews.authentication.k8s.io` for the `iam-control` ServiceAccount; the egress to the Kubernetes API is its own NetworkPolicy rule.

### Data, hooks and rollout

- **GW-FR-15** (refines FR-49, FR-57) `service iam-bootstrap` is idempotent: a second run with the same arguments exits 0 and changes nothing; `--principal <name>=<service-account-subject>` (repeatable) seeds declared service principals; the Argo CD hook Job is always enabled and takes `bootstrap.adminUserId` and the declared principals from values. `service migrate` runs as a PreSync hook; a pull request that adds a non-additive migration fails a check (a documented marker allows an exception with a reason).
- **GW-FR-16** (refines FR-14, FR-57, NFR-15) The gateway connects to the PostgreSQL instance directly in session mode: the values schema rejects a database host that names a pooler, the relay leadership refuses to start when a session-state probe shows the connection is pooled, and an integration test shows that advisory-lock leadership and `LISTEN`/`NOTIFY` work on a direct connection and fail through a transaction-mode pooler.
- **GW-FR-17** (refines FR-43, FR-57, NFR-5) `service drain` is the preStop, the grace period is at least 120 s and at least the sum of `DRAIN_PROPAGATION_DELAY`, `SHUTDOWN_GRACE_PERIOD`, the stream-close jitter and a margin, the canary is by replica ratio, and a rolling restart under steady load loses no accepted request.
- **GW-FR-18** (refines FR-57, NFR-21, NFR-19) The capacity of the gateway is measured on the test node and on prod before exposure; requests and replica settings come from the measurement; the p95 budget is stored in the chart's PrometheusRule; the memory fit against the org budget (0.50 GB for the whole api-gateway service, both workloads and all their pods) is checked and any excess is raised to the org plan; the cost of the edge hop is measured and recorded in ADR 0033.
- **GW-FR-19** (refines FR-73; conditional on A1-false) A rehearsed dump and restore of a found gateway PostgreSQL store (counts, checksums, security audit chain verification, outbox republish) fits a 15-minute write freeze, with rollback when it does not.

### Observability

- **GW-FR-20** (refines FR-57, NFR-26) The chart scrapes `/metrics` on 9092 (gateway) and 8081 (`iam-control`) through ServiceMonitors, ships alert rules for the p95 budget, audit pending, certificate reload failure, revocation propagation and Kafka gate failure, and every log line stays JSON on stdout.

### Contributions to org epics

- **GW-FR-21** (refines FR-34, NFR-15; E5 S5.1, S5.5) The gateway works with a Valkey ACL user limited to the `rl:` prefix and the scripting commands it needs, tolerates a Valkey loss (ADR 0027 degradation, evidenced in a drill), and needs no Valkey code change.
- **GW-FR-22** (refines FR-30 to FR-33, NFR-8, NFR-15; E5 S5.2 to S5.4, S5.6) The gateway's topics follow the naming and envelope rules (sample events validate against the org schema), declare their prefix in values, pass the cross-service ACL isolation tests and have a scripted state check for the Kafka restore drill.
- **GW-FR-23** (refines FR-14; E25 S25.3) A gateway-owned test and a connection-sizing table prove the session-mode requirement and feed the org sizing.
- **GW-FR-24** (refines FR-19, FR-21, FR-25; E26 S26.1, S26.2, S26.5) The repository provides the passthrough backend fixture and the heartbeat and idle-timeout figures that the edge spike needs, and answers the edge ADR's "gateway feature list" with the verified facts of `research.md`.

### Delivery

- **GW-FR-25** (refines FR-55, FR-57) A Tilt fragment and `values-local.yaml` run the gateway in k3d; the compose development stack stays.
- **GW-FR-26** (refines FR-57, NFR-30) Documentation, the architecture model, the ADR index and the runbooks match the new deployment; ADRs 0033 to 0036 record the amendments.
- **GW-FR-27** (refines NFR-17) Each change to a protected file is a maintainer request listed in `architecture.md`; no agent edits a protected file or a steering file.

## Non-Functional Requirements

- **GW-NFR-1** (refines NFR-5) A rolling restart under steady load loses 0 accepted requests; the error ratio stays under max(0.5 %, 2 times baseline); `maxUnavailable` is 0.
- **GW-NFR-2** (refines NFR-21) The absolute p95 budget comes from the P2 measurement and is stored in the alert rules; until then only relative triggers apply.
- **GW-NFR-3** (repository bars, NFR-29) New and changed Rust code keeps 100 % line and function coverage, 0 surviving mutants, 0 clippy findings, 0 complexity and architecture violations; the helm-unittest suites and the contract snapshot checks are part of the verification list.
- **GW-NFR-4** (refines NFR-12, NFR-13, NFR-14) Pods stay non-root with a read-only root filesystem, dropped capabilities, `RuntimeDefault` seccomp and Pod Security `restricted`; no plaintext secret is committed; every namespace is default deny; the spoofing of the client address and the acceptance of foreign ServiceAccount tokens have negative tests.
- **GW-NFR-5** (refines NFR-11, NFR-25) 100 % of images are referenced by digest, signed and multi-arch; the image builds natively on arm64.
- **GW-NFR-6** (refines NFR-24) The chart defaults hold no cloud-specific value; AWS appears only as optional values or tooling (`aws-load-tests`).
- **GW-NFR-7** (refines NFR-19) Requests are set from measurement; the CPU has no limit and the memory request equals the limit; the memory fit against the org budget is a recorded decision.
- **GW-NFR-8** (compatibility) Rolling updates keep N and N-1 compatible: additive migrations, unchanged topic formats, unchanged route-file format; the REST and GraphQL snapshots change only in a story that says so.
- **GW-NFR-9** (refines NFR-26) The metrics catalogue changes only by the named additions (certificate reload failures, PROXY header refusals); no metric label carries an address, a subject id or a path.
- **GW-NFR-10** (refines NFR-2, NFR-30) Node-loss behaviour of two replicas on two nodes is documented in the runbook with the measured recovery.
- **GW-NFR-11** (documentation gates) The documentation gates (`make.docs_check`, repository lint) pass for every changed document; documents cite only commands, paths and variables that exist.

## Product Scope

In scope: the 23 stories of `epics.md` (Epics 5, 16, 25, 26); code under `crates/`, `deploy/chart/`, `tests/`, `features/`, workflows under `.github/workflows/`, `docs/`, `workspace.dsl`, `scripts/` (unprotected only).

Out of scope: library chart, edge, Kafka, Valkey and PostgreSQL platform charts; the Argo CD discovery and promotion machinery; route files of other services; notification-service pull requests; legacy teardown; changing a quality threshold or a protected file without the maintainer label.

Traceability to the org plan: GW-FR-1 to GW-FR-4 map to S16.1 (SQS and gate tier) and S16.4 (access-log store); GW-FR-5 to GW-FR-9 and GW-FR-15 to GW-FR-20 map to E16 (S16.2, S16.3, S16.4, S16.8, S16.9, S16.10); GW-FR-10 to GW-FR-12 to S16.5, S16.6, S16.11; GW-FR-13 and GW-FR-14 to S16.7; GW-FR-19 to S16.12; GW-FR-21 and GW-FR-22 to E5; GW-FR-23 to E25; GW-FR-24 to E26; GW-FR-25 and GW-FR-26 to the proposed S16.13; GW-FR-27 to NFR-17 across every story (owned by S16.3).
