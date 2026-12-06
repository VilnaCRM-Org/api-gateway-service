# Implementation readiness: run api-gateway-service on Kubernetes (issue #29)

Bundle: `specs/29-k8s-migration/`. Org source: `specs/issue-307-k8s-native-platform/` in VilnaCRM-Org/bootstrap-infrastructure#311 (migration strategy v1.0, PRD, architecture, epics, readiness report).

## Reviewer

Independent readiness review, 2026-12-06, by a reviewer subagent that did not write the bundle. Inputs: the seven bundle files at commit `f48ca2d`, the code of `api-gateway-service` at that commit (Cargo manifests, `crates/`, `deploy/`, `docs/`, ADRs 0019 and 0028, `migrations/`, `protected-config.toml`, `.claude/rust-sdlc.yml`, the Makefile), the org bundle, the plugin planning contract (`rust-backend-sdlc` command `rs-sdlc-plan` and skill `bmad-autonomous-planning`) and the repository skill `bmad-autonomous-planning`. The review replaces the self-check of the worker session; the worker's earlier findings stay fixed and are not repeated here.

## Claims verified against the code

| Claim | Result | Evidence |
| --- | --- | --- |
| PROXY protocol v2 already exists | confirmed | `bootstrap/gateway/edge/proxy.rs` (v2 only, `LOCAL`, IPv4 and IPv6, `MAX_PAYLOAD` 1024), `listener.rs` `log_proxy_refused`, `GATEWAY_PROXY_PROTOCOL` in `config.rs`; no trusted-source list |
| Certificate hot reload already exists | confirmed | `listener.rs`: `ReloadableCertificate`, `watch_files`, `RELOAD_INTERVAL` 1 s, `Checked::Rejected` and `Checked::Unreadable` keep the old pair |
| SQS used only for readiness | confirmed, wording corrected | `shared_infrastructure::messaging` is only a client factory (`SqsSettings`, `sqs_client`) used by `SqsProbe` in `bootstrap.rs` `probes()`; there is no publisher (run summary said "unused publisher") |
| `KAFKA_CONFIG_GATES=enforce` needs RF 3 and min ISR 2; `relaxed` refused in prod | confirmed | `iam_domain::kafka_topic::{config_gates, rules}` (`Enforce`: min ISR 2, RF 3, ACL checks; `Relaxed`: at least 1, ACL skipped), `config.rs` `kafka_environment_rules` |
| Access-decision store reads Loki only | confirmed | `LokiAccessLogQuery` (LogQL) behind the domain port `iam_domain::port::AccessLogQuery`, `LokiPushAccessLogSink`, `LOKI_QUERY_URL` required outside dev and test |
| `iam-bootstrap` is not idempotent | confirmed | `command/iam_bootstrap.rs`: exit 1 when an active administrator assignment exists; flags `--admin-user`, `--admin-service`, `--iam-host`, `--repair-routes`, no principal seeding |
| ADR 0028 reading | confirmed | "hot path" occurs once, in the rejected ALB or ingress row, with a second reason (routes are IAM state); the accepted design is an L4 NLB with PROXY v2; reading "no TLS-terminating or request-reading proxy" matches org ADR-5 and research G-5 |
| Deploy artefacts, Bats counts, Loki retention | confirmed | 18 YAML files, `deploy-manifests.bats` 28 tests, `deploy-platform.bats` 27, Loki 2160 h and 9600 h; HPA 6 to 9, grace 90 s, `minDomains: 3`, NLB deregistration 120 s |
| Paths, ADR numbers, endpoints | confirmed | every cited existing path resolves; `tests/fixtures/` and `tests/k3d/` are new paths created by stories; ADRs 0033 to 0036 are free (last 0032); the endpoints the drills call are in the OpenAPI snapshot |
| Protected files | confirmed | PC-1 to PC-7 name only files of `protected-config.toml`; no story edits `AGENTS.md`, `CLAUDE.md` or `.claude/**` |

## Findings

| Id | Severity | Finding | Artifact | Status |
| --- | --- | --- | --- | --- |
| IR-1 | BLOCKING | Cross-plan cycle: Story 26.5 (the gateway part of org S26.5, P0) depended on 16.5 and 16.6 (P2), while 16.5 and 16.11 depend on org S26.5 | `epics.md` | Fixed: 26.5 depends on 26.2 only and lists the 16.5 and 16.6 hardening as planned follow-ups; 16.5 sends its facts to the ADR owner as an update |
| IR-2 | BLOCKING | Cross-plan cycle: Story 25.3 (gateway part of org S25.3, P0) depended on 16.8, which needs org S2.4; org E2 depends on E25 | `epics.md` | Fixed: 25.3 depends on none and tests the session properties itself; 16.8 extends that test with its guard |
| IR-3 | MAJOR | Six story headers were corrupted: the org id read "S16." and NFR ids that do not exist (GW-NFR-6.1, 5.2, 4.3, 9.5, 8.8, 10.10) | `epics.md` | Fixed: org ids S16.1, S16.2, S16.3, S16.5, S16.8, S16.10 restored, "Also covers" lists real ids |
| IR-4 | MAJOR | Gate keys `make.check_requirements` and `make.lint_actions` are not in `.claude/rust-sdlc.yml` | `epics.md`, `architecture.md` | Fixed: `make.validate_configuration` in 16.5; the actions lint is named as the `lint-actions` target of `lint-repo` |
| IR-5 | MAJOR | Effort: the E5, E25 and E26 slices sum to 11 days, the bundle said 8 and "counted in their org epics" | `architecture.md` | Fixed: 37 + 11 = 48 for Epic 16, 11 slice days raised to the org owners, repository total 59 |
| IR-6 | MAJOR | The NetworkPolicy had no ingress to 8081 of `iam-control` for the route-register Job pods (org strategy 3.5), so Story 16.7 could not work | `prd.md`, `epics.md` | Fixed in GW-FR-9 and Story 16.4 (task and criterion) |
| IR-7 | MAJOR | `GATEWAY_PROXY_TRUSTED_CIDRS` was to hold the "edge pods' CIDR", which k3s does not have (per-node pod CIDR slices) | `prd.md`, `architecture.md`, `research.md`, `epics.md` | Fixed: the cluster pod CIDR as a platform-published value, NetworkPolicy as the primary guard; org finding O-6 |
| IR-8 | MAJOR | Memory budget misread: the org 0.50 GB covers the whole api-gateway service (both workloads, 4 pods in prod), not two gateway pods | `research.md`, `prd.md`, `epics.md` | Fixed; Story 16.10 criterion records the fit or the excess; org finding O-9 |
| IR-9 | MAJOR | Audit-lane retention Q-2 was left as a product-owner blocker on Story 16.4 | `architecture.md`, `prd.md`, `research.md`, `epics.md` | Fixed by decision D-1 below (auto-answered, overridable) |
| IR-10 | MAJOR | Several requirements were covered only by a header claim with no criterion: GW-NFR-4 and GW-NFR-6 (16.3), GW-NFR-5 (16.2), GW-NFR-9 (16.5), GW-FR-14 (16.7), GW-FR-20, GW-NFR-7, GW-NFR-10 (16.10); success criterion SC-9 had no story | `epics.md`, `product-brief.md` | Fixed: seven criteria added; SC-9 mapped to 16.2 and org S8.8 |
| IR-11 | MAJOR | GW-FR-7 listed "the four listener ports and 9092" (five ports, contradicting the mesh removal) and a Deployment instead of Rollouts | `prd.md` | Fixed: ports 8443, 9090, 9091, 9092; both Rollouts |
| IR-12 | MINOR | Placement: the `AccessLogQuery` port is in the domain layer; the gate rules live in `iam_domain::kafka_topic::rules` and the topic inspector | `architecture.md` | Fixed |
| IR-13 | MINOR | G-A2 cited FR-49 and NFR-24 of issue #8; the Loki config and ADR 0019 cite NFR-25 | `research.md` | Fixed |
| IR-14 | MINOR | The Kubernetes client sends only `get`, `list`, `watch`; TokenReview needs a `create` POST | `architecture.md` | Fixed (noted in placement) |
| IR-15 | MINOR | Story 16.4 org dependency "S9" is not a story id | `epics.md` | Fixed: S9.3 |
| IR-16 | MINOR | The grace sum counts the 5 s stream jitter that already lies inside `SHUTDOWN_GRACE_PERIOD` | `architecture.md` | Accepted: conservative margin, stated in the table |
| IR-17 | MINOR | Org NFR-29 asks for Python helpers instead of new bash helpers; the plan adds bash scripts | `architecture.md` | Accepted: NFR-29 binds bootstrap only; this repository's helpers are bash with shellcheck and Bats |
| IR-18 | MINOR | Delivery order put 26.5 late and the 5.x stories with P2 work although org E5 is P1 | `architecture.md` | Fixed |

Counts: 2 BLOCKING (2 fixed), 9 MAJOR (9 fixed), 7 MINOR (5 fixed, 2 accepted). No finding is open.

## Decision recorded by this review

- **D-1 (Q-2, audit-lane retention).** Auto-answered with the recommended option 1: VictoriaLogs keeps both lanes for the platform retention (3 days prod, 2 days test); the 400-day evidence of NFR-25 (issue #8) stays the PostgreSQL security audit log, as ADR 0019 already states; `ACCESS_LOG_QUERY_MAX_RANGE` is capped at `72h` prod and `48h` test; ADR 0036 records the deviation from the 400-day Loki audit lane. Why: the org strategy binds short log retention with evidence attached at fire time (FR-50, R28), and options 2 and 3 add memory or write load against R27. Overridable by the product owner until Story 16.4 merges; an override reopens the 16.4 sizing.

## Requirement coverage

Every GW-FR and GW-NFR refines an existing org FR or NFR (each id checked in the org PRD) and is named by at least one story whose criteria test it.

| Requirement | Stories |
| --- | --- |
| GW-FR-1 to GW-FR-3 | 16.1 |
| GW-FR-4, GW-FR-8, GW-FR-9 | 16.4 |
| GW-FR-5 | 16.2, 16.3 |
| GW-FR-6, GW-FR-7, GW-FR-27 | 16.3 |
| GW-FR-10 | 16.5 |
| GW-FR-11 | 16.6 |
| GW-FR-12 | 16.11 |
| GW-FR-13, GW-FR-14 | 16.7 |
| GW-FR-15 | 16.8 |
| GW-FR-16 | 16.8, 16.10, 25.3 |
| GW-FR-17 | 16.9 |
| GW-FR-18, GW-FR-20 | 16.10 |
| GW-FR-19 | 16.12 |
| GW-FR-21 | 5.1, 5.5 |
| GW-FR-22 | 5.2, 5.3, 5.4, 5.6 |
| GW-FR-23 | 25.3 |
| GW-FR-24 | 16.5, 26.1, 26.2, 26.5 |
| GW-FR-25, GW-FR-26 | 16.13 |
| GW-NFR-1 | 16.9 |
| GW-NFR-2, GW-NFR-7, GW-NFR-10 | 16.10 |
| GW-NFR-3 | 16.1 and every story that changes Rust code |
| GW-NFR-4 | 16.3, 16.5, 16.7 |
| GW-NFR-5 | 16.2, 16.3 |
| GW-NFR-6 | 16.1, 16.3 |
| GW-NFR-8 | 16.8 |
| GW-NFR-9 | 16.5 |
| GW-NFR-11 | 16.13 |

## Structural checks

| Check | Result |
| --- | --- |
| Plugin verification block (`N=29`) | silent: seven files, four PRD H2s, Tech Stack, Constraints within the limit with parts (a) then (b), 23 stories, 23 `Depends on:` lines, 23 criteria blocks, no duplicate id |
| Each story holds Given, When and Then | yes, 68 criteria |
| Story ids ascend; every `Depends on:` id is an earlier story | yes; the in-bundle graph is acyclic, and after IR-1 and IR-2 no P0 story waits for a P2 story |
| Strategy consistency | direct session-mode connection to the CloudNativePG PostgreSQL 19 instance (no PgBouncer for the gateway), one KRaft broker with the explicit `single-broker` gate, VictoriaLogs and Vector, L4 TLS passthrough with PROXY v2, thin chart on `vilna-service`, Argo Rollouts, cosign and digests, promotion through `deploy/prod`: no contradiction found |
| Effort | Epic 16 48 days against org 37 (+11, per story); slices 11 days; total 59 |

## Open conditions (not blockers)

- Protected-change requests PC-1 to PC-7 need a maintainer with the label `approved-config-change` (owner: maintainers).
- Org prerequisites not yet merged: S7.2, S7.3, S7.6, S7.7, S7.11, S7.12, S6.1 to S6.3, S9.3, S2.4, S3.2, S3.7, the edge ADR S26.5 (owner: bootstrap-infrastructure); the dependent stories land their repository-local part first.
- D-1 can be overridden by the product owner until Story 16.4 merges.
- The memory fit (IR-8) is decided by measurement in Story 16.10 and escalated to the org plan if exceeded (owner: Story 16.10).
- The security-sensitive code of Story 16.7 needs its own independent review before commit (owner: Story 16.7).

## Findings the org epics must change

| Id | Org story | Change |
| --- | --- | --- |
| O-1 | S16.1 | Add the explicit `single-broker` Kafka gate level (enforce refuses RF 1 in prod); size 2 to 4 days |
| O-2 | S16.4 | VictoriaLogs takes the Loki push but not LogQL: add the LogsQL reader and readiness check to the story, record retention decision D-1; size 3 to 6 days |
| O-3 | S16.5, S16.6, S26.5 | PROXY v2 and certificate reload already exist: the S26.5 criterion "features E16 must add (PROXY v2, certificate reload)" becomes "verify"; S16.5 and S16.6 become verification plus hardening (trusted sources, refusal and reload-failure metrics), each +1 day; S26.5 must not wait for them; the gateway half of R25 is retired |
| O-4 | S16.7, S7.3 | TokenReview needs one cluster-scoped rule (`create` on `tokenreviews`) as a recorded exception to "nothing cluster-wide", and the management API needs ingress from route-register Job pods; size 5 to 6 days |
| O-5 | S16.8 | `iam-bootstrap` exits 1 on a repeat run and cannot seed principals today: idempotency and `--principal` are new code; size 3 to 4 days |
| O-6 | S3.1 or S4.4 | Publish the cluster pod CIDR as a platform value for the gateway's PROXY trusted-source list |
| O-7 | S25.3 | The gateway's session test is delivered in P0 without depending on S16.8 |
| O-8 | E16 | Add S16.13 (Tilt fragment, local values, documents and model, 2 days) or move it into E10 S10.3 |
| O-9 | S4.9, S16.10, R27 | The 0.50 GB api-gateway line must cover `iam-gateway` and `iam-control` (4 pods in prod) against ADR 0028's 2 GiB per gateway pod; recheck after the S16.10 measurement |
| O-10 | S7.2, S7.3 | Library gaps: probe path and port overrides, exec preStop, several Service ports, a metrics port distinct from the app port, EndpointSlice read in upstream namespaces |
| O-11 | S7.6 | `kafka-provision` has no byte-rate quota; the `iam-gateway-bootstrap` quota is lost unless added |
| O-12 | S5.2 | Record the gateway deviation: `user.events.v1` dead letters stay in PostgreSQL, not in a DLQ topic |
| O-13 | E5, E25, E26 | Gateway slice effort (11 days) is not in those epics' estimates |
| O-14 | S16.12 | The gateway has no SQS queue to drain; drop that checklist item for the gateway |

## Verdict

Verdict: ready
