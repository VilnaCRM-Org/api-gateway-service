# Architecture: run api-gateway-service on Kubernetes (issue #29)

## Tech Stack

- Rust toolchain 1.99.1 (`rust-toolchain.toml`), edition 2024.
- Crates of `[workspace.dependencies]` that the change uses: `axum`, `hyper`, `hyper-util`, `hyper-rustls`, `rustls`, `rustls-pki-types`, `tokio`, `tokio-rustls`, `sqlx` (postgres, migrate), `krafka`, `redis`, `arc-swap`, `serde`, `serde_json`, `clap`, `tracing`, `tracing-subscriber`, `moka`, `thiserror`, `rstest`.
- Crates removed: `aws-config`, `aws-sdk-sqs` and the dev dependency `aws-smithy-mocks`; `aws-lc-rs` (the TLS and token provider) stays.
- Crates added: none. The trusted-source list of the PROXY header is parsed with `std::net`; the TokenReview call reuses the hand-written Kubernetes client of `iam-infrastructure`.

## Constraints

(a) Commit convention: commit each story with the hooks active as `<type>(#29): story N.M <title>` (type one of feat, fix, refactor, build, chore, ci, docs, style, perf, test). Stay on the branch the plugin checked out and never commit on `main`; never push, the plugin command pushes; never bypass a hook.

(b) Story dispatch: a story whose `Depends on:` stories are done is independent.
When the rust-backend-sdlc:rust-implementer agent is available, independent stories may run as parallel subagents under the DB rule; otherwise implement stories sequentially under the same DB rule.
DB rule: parallel agents run only the DB-free targets `make.format` (make format), `make.lint_code` (make lint-code), `make.unit_tests` (make unit-tests), `make.architecture` (make architecture) and `make.complexity` (make complexity); one serialized verify step at a time runs the DB-backed targets `make.setup_test_db` (make setup-test-db), `make.integration_tests` (make integration-tests), `make.tests_with_coverage` (make tests-with-coverage), `make.e2e_tests` (make e2e-tests) and `make.sqlx_prepare` (make sqlx-prepare). A target that reads not available is skipped and reported.

- Never edit a file of `protected-config.toml` or a steering file (`AGENTS.md`, `CLAUDE.md`, `.claude/**`); a story that needs one writes the maintainer request of its section "Protected-change requests" and carries on with the part that does not.
- Run every tool through make; chart, k3d and migration checks are targets of `make/service.mk`, never raw `helm`, `kubectl` or `docker` calls.
- Regenerate the contract snapshots and `workspace.dsl` in the story that changes a contract or a relation; never edit them by hand.
- Thresholds only tighten; no `#[allow]`, no coverage or mutation exclusion.
- A removed variable leaves `docs/environment.md`, `.env`, compose files and the chart in the same story.
- Touch no notification-service pull request; hand its principal and route over in a note.
- Migrations stay additive and applied ones are never edited.

## Current state and target state

| Concern | Today (commit `8342051`) | Target |
| --- | --- | --- |
| Cluster | EKS, 3 AZ, dedicated node pool `iam-gateway`, namespace `iam` | k3s, one AZ, two EC2 nodes in prod and one in test, namespace `api-gateway`, no node-pool selector |
| Front door | AWS NLB, IP targets, PROXY v2, deregistration delay 120 s | k3s ServiceLB, edge TLSRoute passthrough with PROXY v2 to the ClusterIP Service on 8443 |
| TLS | rustls in the pod, files from a Secret, 1 s reload poll | unchanged code; Secret issued by cert-manager (HTTP-01), mounted without `subPath`; reload failures observable |
| Replicas | HPA 6 to 9, one per zone | 2 in prod, 1 in test; HPA decided by S16.10 |
| Spread | zone `DoNotSchedule`, `minDomains: 3`, host `ScheduleAnyway` | host `ScheduleAnyway` only |
| Readiness floor | `READINESS_AZ_FLOOR` per zone | `READINESS_AZ_FLOOR=1`, `UPSTREAM_ZONE_AWARE=false` |
| Packaging | 18 plain YAML files, Bats suite of 28 tests | `deploy/chart` on `vilna-service`, helm-unittest suites |
| Image | `ghcr.io/vilnacrm-org/api-gateway-service:0.1.0` by hand | multi-arch, signed, digest in `release.yaml` |
| Kafka | Strimzi, 3 brokers, RF 3, min ISR 2, gates `enforce` | shared single broker, RF 1, min ISR 1, gates `single-broker` |
| Valkey | primary and 2 replicas with Sentinel, TLS | shared standalone `valkey`, ACL user, prefix `rl:` |
| Logs | Loki (push and LogQL query), Alloy | VictoriaLogs (Loki-compatible push, LogsQL query), Vector |
| Database | any `DATABASE_URL` | `pg-rw` direct, session mode, guard against pooling |
| Bootstrap | Job `iam-bootstrap`, exit 1 on repeat | idempotent hook with declared principals |
| Route registration | manual with a hand-minted token | `route-register` Job with a projected ServiceAccount token |
| Messaging | SQS probe, `AWS_REGION` required | none |
| East-west | listener 8444, Service `iam-gateway-mesh` | none, NetworkPolicy |

## Target topology

```text
client --TLS--> Route53 --> node EIP :443 --> ServiceLB --> edge (TLSRoute passthrough, PROXY v2)
                                                                  |
                                              ClusterIP iam-gateway :443 -> pod :8443  (rustls, PROXY v2 header read first)
pods of api-gateway:  iam-gateway (Rollout, `service gateway`)   probe 9092 (/internal/*, /ping, /metrics)
                      iam-control (Rollout, `service serve`)     8081 (/api/*, /ping, /metrics)
                      hooks: migrate (PreSync), iam-bootstrap (before the Rollouts), route-register (last canary step)
egress: kafka:9093 (SCRAM over TLS) | valkey:6379 | pg-rw:5432 (iam-control, hooks migrate and iam-bootstrap) | kube API | VictoriaLogs | upstream namespaces
```

## Placement of every change

| Change | Where |
| --- | --- |
| Remove SQS | `crates/shared/infrastructure` (`messaging`), `crates/internal/health-check/infrastructure` (`probe/sqs`), `crates/service` (`cli`, `config`, `bootstrap`), workspace `Cargo.toml` |
| Gate level `single-broker` | domain `iam_domain::ConfigGates` (new variant) and the rule evaluation in `iam_domain::kafka_topic::rules`, the inspector `iam-infrastructure/src/kafka/topic_inspector.rs`, `crates/service/src/config.rs` (`kafka_environment_rules`, `config_gates`) |
| Access-decision store | port `AccessLogQuery` stays in the domain layer (`iam_domain::port::access_log_query`); new adapter `VictoriaLogsAccessLogQuery` next to `LokiAccessLogQuery` in `iam-infrastructure/src/access_log_query`; push stays in `LokiPushAccessLogSink`; selection by `ACCESS_LOG_STORE` (`loki` or `victorialogs`) in `crates/service/src/config/access_log_query.rs` |
| Trusted PROXY sources | `crates/service/src/bootstrap/gateway/edge/proxy.rs` and `edge.rs` (`Edge::standard`), setting `GATEWAY_PROXY_TRUSTED_CIDRS` in `config` and `cli` |
| TLS reload visibility | `bootstrap/gateway/listener.rs` (`apply`, `log_rejected`) emits metric events; catalogue gets `tls_reload_failures_total` and `proxy_header_refused_total` |
| ServiceAccount token | `iam-infrastructure/src/kubernetes/token_review.rs` (adapter over the existing client), composite verifier in `iam-infrastructure/src/token.rs` (the client sends only `get`, `list` and `watch` today; TokenReview adds one `create` POST), wiring in `crates/service/src/bootstrap.rs`; no domain change beyond the principal mapping value object |
| `iam-bootstrap` | `crates/service/src/command/iam_bootstrap.rs`, `crates/service/src/cli.rs` (`IamBootstrapArgs`) |
| Session guard | `iam-infrastructure` relay leadership adapter (refuses leadership unless session affinity is established for the lease lifetime: session-level marker, advisory lock visible in `pg_locks` under the connection's pid and a stable pid across statements and a transaction boundary, rechecked at the opening of every relay batch (`lease_leadership.rs` `open_batch`: before any write, rollback on failure; a running batch ends under its opening check); `pg_stat_activity.client_addr` for that pid must equal the pod IP from the downward API, which a pooler cannot satisfy, and `pg_stat_activity.client_port` for that pid must be the local port of one of this process's own sockets to the database address (sqlx 0.9.0 does not expose it, so it is read from `/proc/self/net/tcp` and `tcp6` and matched against the socket inodes under `/proc/self/fd`; `prod` refuses leadership where `/proc` is unavailable, `dev` and `test` skip the check with a warning), which a same-pod pooler's socket is not; the chart renders no sidecar in the `iam-control` pod and its schema allows none (`POD_IP` is always set by the chart and required by the values schema; when unset with `APP_ENV=prod` the guard refuses leadership; only with `APP_ENV` `dev` or `test` (local Compose and CI) is the address check skipped with a warning, and the other checks apply); equal pids alone are not evidence), `crates/service/src/bootstrap/outbox_relay.rs` |
| Mesh removal | `command/gateway.rs` (`Sockets`, `bind_all`, `ProxyRouters`, `start_proxy`), `config.rs` (five different addresses become four), `pipeline` (`with_service_callers` stays for the management API only if its caller rule is still needed) |
| Chart | `deploy/chart/**` |
| Chart targets | `make/service.mk` (unprotected) |
| Scripts | `scripts/ci/check-additive-migrations.sh`, `scripts/probe/passthrough.sh`, `scripts/drill/*.sh` (unprotected paths) |
| k3d tests | `tests/k3d/**` (unprotected) |

## Chart design (`deploy/chart`)

- `Chart.yaml` depends on `vilna-service` (OCI, version and digest in `Chart.lock`); `templates/` holds `{{ include "vilna-service.all" . }}` plus the extras the library does not cover: Certificate, `iam-gateway-peers` headless Service, the decision and internal Services, the `iam-fleet` ConfigMap, the TokenReview ClusterRole and binding, the NetworkPolicy ports of the gateway.
- Values: `gateway.*` and `control.*` blocks (replicas, resources, env, probes, ports, spread, grace), `tls.*`, `bootstrap.adminUserId`, `bootstrap.serviceAccounts[]` (allowed ServiceAccounts with their grants), `kafka.topics|users|acls`, `database.host`, `valkey.*`, `accessLog.*`, `alerts.p95BudgetSeconds`. `values.schema.json` rejects a database host that names a pooler, a `tls.subPath`, a `terminationGracePeriodSeconds` below 120 and `KAFKA_CONFIG_GATES=relaxed`.
- Library gaps found while reading the code (each goes to org story S7.2 or S7.3 as a finding, with a local override until it lands): probe path and port overrides, an exec preStop, more than one Service port, a metrics port that is not the application port, EndpointSlice read access in other namespaces (G-H).
- Hooks: PreSync `migrate` Job (`service migrate`, `DATABASE_URL` to `pg-rw`), hook Job `iam-bootstrap` after it (sync wave), `route-register` is the library template of S7.7.
- Retired Bats invariants (`tests/CLI/bats/deploy-manifests.bats`, 28 tests) map to helm-unittest suites: kept as they are (CPU and memory, runtime threads and downward API, probes, peers headless, control Service, shared hard bound, PDB, read-only RBAC, default deny, control ingress, egress to gateway pods, secrets referenced, ADR indexed: 13); kept with new values (fleet label and replicas, preStop and grace at 120, spread, container ports without 8444, decision and internal Services, control sizing, `rbac: nothing is cluster-wide` with the TokenReview exception, gateway port ingress with 8443 from `edge` only: 8); replaced (NLB annotations by the ClusterIP Service, HPA by the S16.10 decision, Jobs by hooks: 3); moved to other repositories (ingress of upstream namespaces: library chart S7.3: 1); dropped (plain-YAML and trailing-newline checks: 2). Deploy-platform Bats (27 tests) are deleted with the platform YAML; the ones that still apply (topic settings, ACL shape) become chart tests on `kafka.*` values.
- Single-AZ values: prod `replicas: 2`, test `1`; `topologySpreadConstraints` with `kubernetes.io/hostname` `ScheduleAnyway` only; no `nodeSelector`, no tolerations; `READINESS_AZ_FLOOR=1`; `UPSTREAM_ZONE_AWARE=false`; CPU request without limit; memory request equal to limit; sizes from S16.10.

## Rollout, drain and grace

| Value | Source | Setting |
| --- | --- | --- |
| `DRAIN_PROPAGATION_DELAY` | environment default 45 s | 45 s |
| `SHUTDOWN_GRACE_PERIOD` (gateway) | default 20 s, includes streams | 20 s |
| Stream close jitter | 5 s inside the grace | 5 s |
| margin | edge endpoint removal, kubelet sync | 30 s (the 5 s jitter already lies inside `SHUTDOWN_GRACE_PERIOD`, so counting it again adds margin) |
| `terminationGracePeriodSeconds` | sum 100 s, rounded up to the org floor | 120 s, schema minimum, test asserts `>= drain + grace + 5 + 30` |
| canary | replica ratio, 2 replicas: 50 % then 100 %, analysis between | `maxUnavailable: 0`, `maxSurge: 1`, `minReadySeconds: 15` |

A pod that starts draining flips `/internal/ready` to 503 at once, so the EndpointSlice drops it and the edge stops opening new flows; open HTTP/2 connections receive `GOAWAY`, HTTP/1.1 responses `Connection: close`, streams close with 1001 after jitter, clients reconnect through the edge to the other pod. The restart test must use long-lived h2 connections as well as new connections, and records the connection skew between the two pods afterwards.

## Edge, PROXY protocol and TLS

- Facts verified in the code (research 2.3): PROXY v2 is read before the handshake, a connection without it is closed, `LOCAL` is accepted, IPv6 works; certificate reload polls every second and keeps the old pair on a bad one.
- Added: `GATEWAY_PROXY_TRUSTED_CIDRS` (comma-separated CIDRs; empty means any peer, which `check-config` refuses when `APP_ENV=prod` and `GATEWAY_PROXY_PROTOCOL=true`). On k3s edge pods take addresses from the per-node slices of the cluster pod CIDR, so no CIDR names the edge alone: the chart takes the cluster pod CIDR from a required prod value that the platform publishes (k3s default `10.42.0.0/16`, finding for org S3.1 and S4.4). The NetworkPolicy that admits port 8443 only from the `edge` namespace is the primary guard; the list is defence in depth that refuses headers from host-network and node addresses.
- Edge health checks: the edge decides backend health from EndpointSlice readiness, not from a TCP probe of 8443; a probe without a header is a closed connection and a log line, never an outage; recorded in the edge ADR answer (S26.5).
- Cert-manager Certificate: `dnsNames: [api.<domain>]`, `secretName: iam-gateway-tls`, `duration` 2160 h, `renewBefore` 720 h, ECDSA P-256; the kind test uses `duration: 1h` and `renewBefore: 55m` (cert-manager's minimums) to see a renewal in about 5 minutes. The Secret is mounted at `/etc/service/tls` without `subPath`, so the kubelet's atomic symlink swap reaches the pod; reload latency is kubelet sync (up to about a minute) plus the 1 s poll.
- Failure mode: edge pod loss drops every connection it carries (one edge replica per node in prod); clients reconnect through the other record. Recorded in ADR 0033.

## Management API and ServiceAccount tokens (ADR 0034)

- Flow: the `route-register` Job mounts a projected token (audience `iam-control`, 10 minutes, `expirationSeconds` minimum 600) and calls `PUT /api/route-configurations/{host}` with it as the bearer. `iam-control` recognises the issuer of the cluster by an unverified peek at `iss` (routing only, never trust), calls TokenReview with the token and the audience, requires `authenticated` and the audience in the answer, maps `system:serviceaccount:<ns>:<name>` to a service principal through the allow-list `SERVICE_ACCOUNT_ALLOWLIST` (chart `bootstrap.serviceAccounts`), memoises the verdict for at most 30 s through the existing token memo, and denies every unlisted account with 403. Revocation cost: a deleted pod's token stays valid until the TokenReview says otherwise, at most the memo.
- Rights: `iam-control` ServiceAccount gets a ClusterRole with one rule, `create` on `tokenreviews`; network egress to the API server is a named rule.
- Alternatives (ADR 0034): offline verification of the projected token against the cluster JWKS (no per-call API request and no cluster-scoped right, but no pod-binding check and an issuer discovery dependency; k3s issuer settings are not set by the platform); SealedSecret credentials by the bootstrap Job (the org fallback: kept documented, off by default, because it puts a long-lived credential in git-adjacent storage).
- Grants: the principal gets the system role `route-registrar` (routes and upstream of its own hosts only), created by `iam-bootstrap --principal`.

## Kafka and Valkey contracts (ADR 0035)

- `single-broker` gate: accepts RF 1 and min ISR 1; still requires `cleanup.policy=compact`, the compaction lags, `message.timestamp.type=LogAppendTime`, `unclean.leader.election.enable=false`, one partition, and the ACL checks (authorizer present, the gateway principals refused on the state topic). Selection is explicit, so a mis-sized production cluster with RF 3 declared still runs `enforce`.
- Provisioning (org FR-31) from values: topics `iam.policy.state.v1` (1 partition, compact, RF 1, min ISR 1, same config keys as today) and `iam.events.v1` (delete, 7 days); SCRAM-SHA-512 users and ACLs as in the retired `kafkausers.yaml`; the byte-rate quota of `iam-gateway-bootstrap` has no counterpart in the provision Job and is raised to org S7.6 (accepted loss of the quota if refused). Transactional id and group ACLs are required by the relay and the consumer. A restore that loses `iam.events.v1` is not repaired: no procedure republishes published event rows after the 7-day outbox pruning, so the loss of unread ordinary events is accepted and recorded by the restore drill (Story 5.4). Anchors (`iam.security_audit.anchored`) are the exception: they exist only as outbox rows and cannot be rebuilt from the chain without trusting it. A planned restore starts only after a maintenance pass (`MAINTENANCE_INTERVAL`; no on-demand operation exists) has anchored the head and the pipeline holds it (the drill's own audit reads excepted, since each appends a record); the drill never reports "no gap" after an unplanned loss on its own observation (a rewrite that deleted the records after the newest anchor and reset the head verifies): it compares the restored head, without the drill's own audit reads, with independent evidence of the pre-loss head, namely the pipeline's anchors, and the head recorded by a planned drill, stored with the external anchors outside the database owner's control (new in this story), which counts only for a loss inside that drill's write freeze; the `anchored_seq` of the maintenance-pass log line is not evidence (debug level, not outside the operator's control); missing records after the newest anchor end the drill with `unanchored_gap`, and no evidence reaching the pre-loss head records coverage `unknown`; both escalate to the security owner for a signed-off risk decision; the drill verifies the chain with the held anchors in batches of at most 100 (the API limit), waits for a fresh anchor after the restore and records the window; the state topic is the only topic rebuilt, by the resync.
- Valkey: ACL user `rl` with `~rl:*` and the scripting commands the GCRA scripts use; the exact command set is derived by the S5.1 test, not guessed. URL by SealedSecret key `url`. TLS only when the platform's standalone instance offers it (`rediss://` already supported).

## Observability and the access-decision store (ADR 0036)

- Metrics: ServiceMonitors for 9092 and 8081; PrometheusRule from the catalogue: `gateway_residence_seconds` p95 against `alerts.p95BudgetSeconds`, `access_log_audit_pending`, `revocation_propagation_seconds` against the freshness bound, `tls_reload_failures_total`, Kafka gate failure, `rate_limit_store_latency_seconds` and breaker state.
- Access-decision store on VictoriaLogs: first task of S16.4 is a one-day spike that confirms, against the pinned VictoriaLogs version, the Loki-compatible push (stream labels, structured metadata, `204` acknowledgement, tenant header mapping) and the LogsQL query that returns the same records and cursor semantics as `query_range` plus the readiness endpoint. The adapter is added behind `AccessLogQuery`; `ACCESS_LOG_STORE=loki` keeps the old adapter for compose and tests.
- Retention (Q-2): the Loki design kept the access lane 90 days and the audit lane 400 days; the platform plans VictoriaLogs at 3 days in prod and 2 in test. Options: (1) accept the platform retention for both lanes and record that the audit lane's durable evidence is the PostgreSQL security audit chain, not the access-decision log; (2) a second small VictoriaLogs instance with a long retention for the audit lane only (memory about 0.1 GB, one more platform component); (3) write audit-lane records to an append-only PostgreSQL table (more write load, no new component). Decision (auto-answered 2026-12-06 by the independent readiness review with the recommended option, overridable by the product owner until Story 16.4 merges): option 1. Reasons: ADR 0019 already makes the PostgreSQL security audit log the 400-day evidence of NFR-25 (issue #8) and says the Loki lanes age out on their own; the org strategy binds short log retention with evidence attached to issues at fire time (FR-50, R28); options 2 and 3 add memory or write load against a tight budget (R27). Consequences: ADR 0036 records the deviation from the 400-day Loki audit lane; `ACCESS_LOG_QUERY_MAX_RANGE` is capped at `72h` in prod and `48h` in test; an override to option 2 or 3 reopens Story 16.4 sizing.

## Supply chain and CI

- `ci.yml`, `publish.yml`, `promote.yml` call the reusable workflows of bootstrap-infrastructure at a pinned commit; actions stay pinned by SHA (`make.lint_actions` through `lint-repo`, zizmor config is protected).
- `release.yml` (cocogitto) keeps tagging and changelog; the version commit it pushes must not retrigger `publish.yml`: `paths-ignore: deploy/chart/release.yaml` and the release bot's commit filter, proved by a dry run on a branch before merge.
- Multi-arch: the Dockerfile builds natively per platform on amd64 and arm64 runners; the first task of S16.2 builds the prod target on arm64 and fixes what it finds (the `aws-lc-rs` provider and the `libgcc_s` copy are the suspects).
- Gates added in `make/service.mk`: `chart-lint`, `chart-test`, `chart-render`, `chart-k3d-test`, `check-additive-migrations`; joining `make ci` needs `make/gates.mk` (protected) and the verification list of `AGENTS.md` (steering), both maintainer changes.

## Local development

`docker compose` stays for `make start`. `deploy/chart/values-local.yaml` and `deploy/Tiltfile` (fragment: `docker_build`, `helm(values-local)`, port forwards 443 and 9092) run the gateway in the org's k3d cluster with a self-signed issuer and `GATEWAY_PROXY_PROTOCOL=true` behind the local edge.

## Architecture decision records to write

| ADR | Title | Decision | Rejected |
| --- | --- | --- | --- |
| 0033 | Kubernetes on k3s: single AZ, edge TLS passthrough (amends 0028) | "No proxy on the hot path" means no proxy that terminates TLS or reads requests; an L4 forwarder that sees only the SNI and bytes is allowed, as the NLB was, and holds no route table (0028's other reason: routes are IAM state); the edge hop cost is measured (S16.10); invariants of 0028 kept as helm-unittest tests with 2 replicas, host spread, floor 1, no node pool, grace 120 | terminating TLS at the edge; a service mesh; keeping the NLB |
| 0034 | ServiceAccount tokens on the management API | TokenReview, allow-list, memo of 30 s, one cluster-scoped rule | offline JWKS; shared long-lived credentials |
| 0035 | Kafka gate level `single-broker` and platform-owned Kafka (amends 0029) | explicit third level accepted in prod; state rebuildable from the outbox; Strimzi YAML removed | relaxing `enforce`; keeping three brokers |
| 0036 | Access-decision store on VictoriaLogs (amends 0019 and the Loki parts of 0029) | adapter behind `AccessLogQuery`; retention per Q-2 | a Loki instance next to VictoriaLogs |

`docs/adr/0028`, `0029` and `0019` get an "amended by" line and the index in `docs/adr/README.md` gets four rows. ADR 0033 is written as proposed in S16.3 and accepted in S16.10 with the measured numbers.

## Protected-change requests

| Id | Files | Change | Story |
| --- | --- | --- | --- |
| PC-1 | `architecture.toml`, `deny.toml` | remove `aws-config`, `aws-sdk-sqs`, `aws-smithy-mocks` from the allow-lists and ban the AWS SDK family (`aws-config`, `aws-sdk-*`, `aws-smithy-*`, `aws-runtime`, `aws-sigv4`, `aws-types`, `aws-credential-types`), keeping `aws-lc-rs` and `aws-lc-sys` (the rustls provider) allowed | 16.1 |
| PC-2 | `make/tool-versions.mk` | pin the chart renderer, the unit-test plugin and the manifest validator, and the k3d tooling | 16.3 |
| PC-3 | `.yamllint.yml`, `.prettierignore` | ignore `deploy/chart/templates/**` (template syntax is not YAML) | 16.3 |
| PC-4 | `make/gates.mk` and `AGENTS.md` (verification list) | add the chart and migration-check targets to `make ci` and the list | 16.3, 16.8 |
| PC-5 | `tests/CLI/bats/` | delete `deploy-manifests.bats` (16.3) and `deploy-platform.bats` (16.4); cover the new make targets | 16.3, 16.4 |
| PC-6 | `scripts/check-invariants.sh`, `scripts/check-docs.sh` | only if they fail on the new layout; the stories report the exact rule | 16.3, 16.13 |
| PC-7 | `.github/zizmor.yml` | only if a thin workflow needs a documented exemption | 16.2 |

Each request is a pull-request section with the diff, the reason and the story, the label `approved-config-change`, and a session restarted by the maintainer with `ALLOW_PROTECTED_CONFIG_EDIT=1`. Stories keep working on the unprotected parts and mark the protected part blocked, never worked around.

## Delivery order and sizing

Org phase order wins over story ids: P0 first (26.1, 26.2, 26.5 and 25.3, none of which waits for an Epic 16 story), then the 5.x stories in P1 with org E5, then 16.1 and 16.2, 16.3, 16.4, 16.5 to 16.8, 16.9, 16.10, 16.11, 16.13; 16.12 (P3, conditional) closes later. Org size of E16 37 engineer-days; this plan's Epic 16 48: S16.1 +2 (gate level), S16.4 +3 (access-log adapter and decision), S16.5 +1 (trusted sources, metrics), S16.6 +1 (reload failure metric), S16.7 +1 (TokenReview create, principal seeding), S16.8 +1 (idempotent bootstrap), S16.13 new 2 (37 + 11 = 48). Gateway slices of E5 (7 days: 5.1 1, 5.2 2, 5.3 1, 5.4 1, 5.5 1, 5.6 1), E25 (25.3, 1 day) and E26 (26.1, 26.2, 26.5, 3 days): 11 more, not in the org estimates of those bootstrap-owned epics and raised to their owners. Repository total 59 engineer-days.

## Test strategy per layer

- Domain and application: unit tests for the gate level, the principal mapping, the trusted-CIDR check, the additive-migration rule; sibling `tests.rs` files; `make.unit_tests`.
- Infrastructure: integration tests against compose services (PostgreSQL, Valkey with an ACL file, Kafka, a VictoriaLogs container, a stub API server for TokenReview); `make.integration_tests`.
- Composition root: configuration tests for every added and removed variable, `check-config` exit codes, e2e Gherkin for `iam-bootstrap` idempotency and the management API with a ServiceAccount token; `make.e2e_tests`.
- Chart: helm-unittest per template and per values file, schema negative tests, render plus manifest validation; `chart-test`, `chart-lint`.
- Cluster: k3d tests (denial, hooks, reload with a 1 h Certificate, TokenReview, rolling restart); `chart-k3d-test`.
- Mutation: `make.mutation_tests_diff` over the changed Rust code; no surviving mutant.
