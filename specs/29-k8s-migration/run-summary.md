# Run summary: planning bundle for issue #29

- Bundle directory: `specs/29-k8s-migration/`
- Issue: VilnaCRM-Org/api-gateway-service#29, "Run api-gateway-service on Kubernetes" (org E16), plus the gateway slices of org E5, E25 and E26.
- Org source: `specs/issue-307-k8s-native-platform/` in VilnaCRM-Org/bootstrap-infrastructure#311.
- Kind of run: planning only (amended on 2026-12-07 for capability parity with the legacy setup); no production code, test, configuration, protected file or steering file changed.
- Next step: `/rs-sdlc-implement` per story, in the delivery order of `architecture.md`.

## Stages run

1. Brief and plugin contract read (`/rs-sdlc-plan`, `bmad-autonomous-planning` of the plugin and of the repository; repository rules win).
2. Evidence read from code: SQS use, TLS listener, PROXY v2, certificate reload, config gates, `iam-bootstrap`, metrics, migrations, deploy manifests, ADRs 0019, 0027 to 0031, Bats suites, `protected-config.toml`; the issue body through `gh api`.
3. Wrote `research.md`, `product-brief.md`, `prd.md` (27 FR, 11 NFR at that time; 35 FR and 14 NFR after the parity amendment), `architecture.md`, `epics.md` (4 epics, 23 stories, 72 tasks, 57 criteria at the worker's commit, 64 after the independent review), `implementation-readiness.md`, this file.
4. Self-check loop of the plugin skill (round 1 found nothing structural; the content cross-check found the findings listed in `implementation-readiness.md`, fixed in round 2).
5. Independent readiness review (at the earlier round): done on 2026-12-06 by a reviewer that did not write the bundle. It verified the code claims, found 2 BLOCKING, 9 MAJOR and 7 MINOR findings, fixed all but two accepted MINOR ones in the bundle files, auto-answered Q-2 (decision D-1, overridable) and listed 14 findings for the org epics (`implementation-readiness.md`). Verdict: ready.

## Assumptions

> Assumption: SQS is removed directly, because the gateway uses it only for a readiness probe through a client factory, with no publisher (`research.md` 2.2).
> Assumption: ADR 0028 "no proxy on the hot path" is read as no proxy that terminates TLS or reads requests; an L4 forwarder is allowed, as the AWS NLB was (ADR 0033, `architecture.md`).
> Assumption: the mesh listener and mesh namespace are dropped (Q-1); the namespace becomes `api-gateway`.
> Assumption: the access-decision store moves to VictoriaLogs; the audit-lane retention follows decision D-2 (parity decision P-D3: hot store 3 and 2 days, archive 365 days for the access lane and 400 days for the audit lane), which supersedes the earlier D-1; the audit-lane export path is Q-7.
> Assumption: a `single-broker` Kafka gate level is added (ADR 0035) because `enforce` requires RF 3 and min ISR 2.
> Assumption: dead letters stay in PostgreSQL (Q-5); route files move to the user-service repository (Q-4).
> Assumption: Epic 5 stories stay repo-local and independent, because ids ascend and cannot depend on later 16.x stories.
> Assumption: where the gateway's cost differs from the org estimate (org E16 now 57 days, plan Epic 16 59, plus 11 days of E5, E25 and E26 slices, total 70) the delta is recorded per story and escalated to the org plan; the two extra days of Stories 16.14 and 16.15 are open question Q-9.

## Skill triage

Verdicts are for this planning run; the "Used in" column gives the stories where the skill is EXECUTE at implementation. Repository skills (`.claude/skills/`) win over a plugin skill of the same name.

| Skill                         | Source          | Verdict        | Evidence or reason                                                            |
| ----------------------------- | --------------- | -------------- | ----------------------------------------------------------------------------- |
| bmad-autonomous-planning      | repo and plugin | EXECUTE        | Produced the seven-file bundle by its steps; checks below                     |
| api-contract-development      | repo and plugin | NOT APPLICABLE | No route or contract change in a plan; used in 16.4, 16.5, 16.7               |
| api-resource-development      | repo and plugin | NOT APPLICABLE | No operation, command or migration written; used in 16.7, 16.8                |
| architecture-boundary-fixer   | repo and plugin | NOT APPLICABLE | No code; used in 16.1, 16.4, 16.7                                             |
| architecture-model-sync       | repo and plugin | NOT APPLICABLE | `workspace.dsl` untouched in a plan; used in 16.1, 16.4, 16.13                |
| complexity-management         | repo and plugin | NOT APPLICABLE | No code; used when the complexity gate fails in any Rust story                |
| documentation-sync            | repo and plugin | NOT APPLICABLE | `specs/**` is outside the documentation gates; used in 16.1, 16.4, 16.13      |
| load-testing                  | repo and plugin | NOT APPLICABLE | No scenario written; used in 5.5, 16.9, 16.10                                 |
| quality-standards             | repo and plugin | EXECUTE        | Read for the gate list and protected files; PC-1 to PC-7 follow from it       |
| testing-workflow              | repo and plugin | NOT APPLICABLE | No test written; used in every Rust story                                     |
| verification-workflow         | repo and plugin | NOT APPLICABLE | No change to verify beyond the bundle checks below; used at every story close |
| async-runtime-safety          | plugin          | NOT APPLICABLE | No async code; used in 16.5, 16.6, 16.7                                       |
| bmad-fr-nfr-review-gate       | plugin          | NOT APPLICABLE | Post-implementation gate; runs after each epic                                |
| bounded-context-scaffolding   | plugin          | NOT APPLICABLE | No new bounded context; story-1 rule recorded as not triggered                |
| cache-management              | plugin          | NOT APPLICABLE | No cache change (the Valkey store is untouched except ACL, Story 5.1)         |
| clean-architecture-llm        | plugin          | NOT APPLICABLE | No LLM-backed module                                                          |
| code-organization             | plugin          | NOT APPLICABLE | No file moved; used in 16.1, 16.4                                             |
| code-review                   | plugin          | NOT APPLICABLE | No diff to review; the independent review is of the plan                      |
| configuration-management      | plugin          | NOT APPLICABLE | No setting changed in a plan; used in 16.1, 16.4, 16.5                        |
| database-migrations           | plugin          | NOT APPLICABLE | No migration written; used in 16.8 (additive check)                           |
| dependency-policy             | plugin          | NOT APPLICABLE | No manifest edit; used in 16.1 (PC-1)                                         |
| documentation-creation        | plugin          | NOT APPLICABLE | No new page in a plan; used in 16.10                                          |
| implementing-ddd-architecture | plugin          | NOT APPLICABLE | No domain change; used in 16.1 (gate level)                                   |
| observability-instrumentation | plugin          | NOT APPLICABLE | No metric added in a plan; used in 16.5, 16.6                                 |
| query-performance-analysis    | plugin          | NOT APPLICABLE | No query changed                                                              |
| rust-error-handling           | plugin          | NOT APPLICABLE | No error type written; used in 16.7                                           |
| security-audit                | plugin          | NOT APPLICABLE | Security lens runs at review; the plan names it for 16.5 and 16.7             |
| service-scaffolding           | plugin          | NOT APPLICABLE | No new service                                                                |

## Commands run and results

| Command                                                                                             | Result                                                                                                                                                                                                                                                                                                 |
| --------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `git fetch` and `git merge --ff-only origin/main`                                                   | HEAD moved from `bae310e` to `8342051`                                                                                                                                                                                                                                                                 |
| `gh api` read of issue #29                                                                          | exit criteria incorporated                                                                                                                                                                                                                                                                             |
| Plugin "Verification" block with N=29 (at the earlier round) and SPECS_DIR=`specs/29-k8s-migration` | all checks silent (7 files, four PRD H2s, Tech Stack, Constraints 2,052 bytes with both parts in order, 23 stories = 23 Depends on = 23 criteria blocks, no duplicate ids, `Verdict: ready`, regex clean)                                                                                              |
| Dependency-order and coverage scripts (python)                                                      | 0 forward references; every FR and NFR named by a story                                                                                                                                                                                                                                                |
| `scripts/stage-planning-artifacts.sh --dry-run`                                                     | exit 0: 6 files would be staged, nothing written                                                                                                                                                                                                                                                       |
| Repository doc gates                                                                                | not run: `specs/**` is excluded from markdownlint, prettier, typos, `check-docs` and `check-invariants`; markdownlint-cli2 is not installed                                                                                                                                                            |
| Parity amendment checks (2026-12-07)                                                                | 28 stories, 28 `Depends on:` lines, 100 tasks, 107 criteria counted by script; 35 FR and 14 NFR; sums 4+2+3+6+6+4+6+4+3+3+2+3+2 = 48, 48 + 4 + 3 + 2 + 1 + 1 = 59, 7 + 1 + 3 = 11, 59 + 11 = 70; dependency graph acyclic, one edge to a later id (16.11 on 16.14); no forbidden names found by search |
| Formatter (Prettier 3.8.1) from a scratch directory with `--ignore-path /dev/null`                  | the repository root ignores `specs/`, so the check ran from outside it; all seven files pass `--check` with the default configuration of the formatter                                                                                                                                                 |

Self-check rounds used: 2/5 by the worker, plus 1 round after the independent review (plugin verification block silent, staging dry run exit 0: 6 files would be staged).

## Review round 1 (PR #31)

Seven bot review comments (eight findings) were checked against the bundle and the code. Counts after the round: 67 criteria (was 64), 75 tasks (was 73), 23 stories, 27 FR, 11 NFR.

| Comment id             | File                                          | Verdict | What changed                                                                                                                                                                                                                                                                                                                                        |
| ---------------------- | --------------------------------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 4818058207             | `epics.md` (Story 5.4)                        | VALID   | The drill reads the `Location` of the 202 answer and polls `GET /api/bulk-operations/{id}` until `completed` before the version checks, and exits 1 on timeout; one criterion added; `prd.md` GW-FR-22 says so                                                                                                                                      |
| 4818058212             | `epics.md` (Story 5.4)                        | VALID   | Loss of unread `iam.events.v1` events in a restore is stated as accepted and recorded in the evidence template (task, criterion, `architecture.md` Kafka contracts, GW-FR-22); the choice is open to the product owner                                                                                                                              |
| 4818058216             | `epics.md` (Story 16.2)                       | VALID   | Chart push, release pull request, chart digest references and promotion moved from Story 16.2 to Story 16.3 (one task, two criteria); 16.3 now depends on 16.2 and lists org S8.8; 16.2 keeps the image side; coverage rows for GW-FR-5 and GW-NFR-5 and SC-9 name both stories                                                                     |
| 4818058222             | `epics.md` (Story 16.5)                       | VALID   | `Depends on:` is now 16.1, 16.3, 16.4; the Delivery order already put 16.4 before 16.5, so no ordering or critical-path change                                                                                                                                                                                                                      |
| 4818058228             | `epics.md` (Story 16.8) and `architecture.md` | VALID   | The guard needs established session affinity for the lease lifetime (marker, advisory lock under the pid, repeated at every renewal) and `pg_stat_activity.client_addr` for the pid equal to the pod IP (`POD_IP`, downward API), which a pooler cannot fake; equal pids are not enough; criterion extended, GW-FR-16 and the placement row aligned |
| 4818058235             | `prd.md` (GW-FR-2)                            | VALID   | `Cargo.toml` enables `aws_lc_rs` for `rustls` and `jsonwebtoken` and `krafka`, and `crates/service` imports `aws-lc-rs`; the ban now names the AWS SDK family and keeps `aws-lc-rs` and `aws-lc-sys` allowed (GW-FR-2, PC-1, Story 16.1, SC-1, `research.md`, `architecture.md`)                                                                    |
| 4818058241 (finding 1) | `prd.md` (GW-FR-9)                            | VALID   | The current policy admits `vilnacrm.io/iam-role: decision-caller` namespaces to 9091; GW-FR-9 and Story 16.4 keep that rule and gain a positive criterion                                                                                                                                                                                           |
| 4818058241 (finding 2) | `prd.md` (GW-FR-9)                            | VALID   | The current `iam-jobs-egress` policy lets the Jobs reach 5432, the new list did not; GW-FR-9 and Story 16.4 allow the `migrate` and `iam-bootstrap` hook Job pods to PostgreSQL and test it under an installed policy                                                                                                                               |

## Review round 2 (PR #31)

| Comment id                    | File                                    | Verdict | What changed                                                                                                                                                                                                                                                          |
| ----------------------------- | --------------------------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 4818058241 (reply 4818090789) | `architecture.md`                       | VALID   | The diagram egress line now reads `pg-rw:5432 (iam-control, hooks migrate and iam-bootstrap)`; no other text in the bundle says "iam-control only" for PostgreSQL                                                                                                     |
| 4818058228 (reply 4818091431) | `epics.md`, `architecture.md`, `prd.md` | VALID   | A pooler sidecar shares the pod IP: the schema allows no extra container in the `iam-control` pod, a render test asserts the exact container list, the guard also compares `client_port` with the lease socket's local port, and a criterion covers a same-pod pooler |
| Reviewer note                 | `epics.md`, `architecture.md`, `prd.md` | VALID   | The 16.8 guard skips the client-address check with a warning when `POD_IP` is unset (local Compose, CI); the chart always sets it and the schema requires it; the integration test sets it; `docs/environment.md` documents it                                        |
| 4818058241 (reply 4818106303) | `epics.md`                              | VALID   | The Story 16.4 upgrade-case criterion denied PostgreSQL to "any other pod" although the policy admits `iam-control`; it now reads "any other pod except `iam-control`"                                                                                                |
| 4818058228 (reply 4818107144) | `epics.md`, `architecture.md`, `prd.md` | VALID   | The skip of the address check when `POD_IP` is unset is limited to `APP_ENV` `dev` and `test`; with `APP_ENV=prod` an unset `POD_IP` refuses leadership, and the 16.8 criterion covers that case                                                                      |

## Review round 3 (PR #31)

Counts after the round: 68 criteria (was 67), 76 tasks (was 75).

| Comment id | File                                        | Verdict | What changed                                                                                                                                                                                                                                                                                                                                                          |
| ---------- | ------------------------------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 4818324619 | `epics.md` (Story 5.4)                      | VALID   | An anchor is only an outbox row (`maintenance_store.rs` `anchor`), pruned after 7 days, so it cannot be rebuilt without trusting the chain; the drill now verifies the chain with the anchors the external pipeline holds, waits for a fresh anchor and records the lost window (task, criterion, `architecture.md`, GW-FR-22); ordinary events stay an accepted loss |
| 4818324624 | `epics.md` (Story 16.4), `prd.md`           | VALID   | The control plane does not call 9091 (current policy: `iam-control` egress to gateway pods is 9090 only; 9091 ingress is decision callers only); the planes rule now reads 9090 from `iam-control` and the gateway pods and 8081 from the gateway to `iam-control`, and the denial test names `iam-control` as denied on 9091                                         |
| 4818324625 | `epics.md`, `prd.md`, `architecture.md`     | VALID   | sqlx 0.9.0 is in `Cargo.lock`; its source is not on this machine, so the claim was not checked in source. The check no longer needs a driver port: it matches `/proc/self/fd` socket inodes against `/proc/self/net/tcp` and `tcp6`; it confirms the client is a socket of this process, not the exact lease socket; `prod` refuses without `/proc`                   |
| 4818324627 | `prd.md` (GW-FR-9), `epics.md` (Story 16.4) | VALID   | GW-FR-9 lists `iam-control` egress to the Kubernetes API (TokenReview), Kafka, VictoriaLogs and DNS; Story 16.4 attributes the Kubernetes API egress to the gateway (endpoint discovery) and `iam-control` (TokenReview), each its own rule; the 16.7 criterion already matches                                                                                       |

## Review round 4 (PR #31)

Counts after the round: 71 criteria (was 68), 76 tasks (was 76).

| Comment id                    | File                                                | Verdict | What changed                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------------- | --------------------------------------------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 4818324619 (reply 4818346797) | `epics.md` (Story 5.4), `architecture.md`, `prd.md` | VALID   | `MAX_ANCHORS` is 100 (`verify_security_audit_chain.rs`, `parse_anchors` in `dto.rs`), so the drill verifies in batches of at most 100. No on-demand anchoring exists, only the maintenance pass every `MAINTENANCE_INTERVAL`, so a planned restore waits for a pass and starts only when the pipeline holds an anchor of the chain head; an unplanned loss with unanchored growth ends 1 with `unanchored_gap` and an escalation for a signed-off risk decision. Head seq read through `recordsChecked` or the newest listed record; the drill's own audit-read records (`security_audit.list`, `read`, `verify`, each of which appends a chain record) are excluded from the gap. Four criteria extended or added |

## Review round 5 (PR #31)

Counts after the round: 72 criteria (was 71), 76 tasks (was 76).

| Comment id                     | File                                                | Verdict | What changed                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| ------------------------------ | --------------------------------------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 4818379729 (thread 4818324619) | `epics.md` (Story 5.4), `architecture.md`, `prd.md` | VALID   | A rewrite that deletes the records after the newest anchor and resets the head verifies, so the drill never reports no gap on its own observation. It compares the restored head, without its own audit reads, with independent evidence of the pre-loss head: the pipeline anchors and the head recorded at a planned drill is new in this story and is stored with the external anchors. Missing records end the drill with `unanchored_gap`; no evidence records coverage `unknown`; both escalate for a signed-off risk decision. A recorded drill head confirms only a loss inside that drill's freeze; the debug-level `anchored_seq` line is not evidence. Criteria: no-evidence case added, no-gap case limited to a loss inside the recording drill's freeze An anchor never confirms a pre-loss head on its own, so after any write window coverage is `unknown`. |

## Review round 6 (PR #31)

Counts after the round: 72 criteria (was 72), 76 tasks (was 76).

| Comment id | File                                                 | Verdict | What changed                                                                                                                                                                                                                                                                                                                                   |
| ---------- | ---------------------------------------------------- | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 4818600140 | `epics.md` (Story 5.4)                               | VALID   | The resync writes the audit record `policy.resync` (`docs/operations.md` "Resync the policy state", step 2), so a head read after it shows growth; the drill now reads the restored head and anchors before `POST /api/policy-resyncs`, in the task and the criterion; the planned-restore gate is unchanged                                   |
| 4818600147 | `epics.md` (Story 16.8), `architecture.md`, `prd.md` | VALID   | The relay has no renewal timer: the lease check runs when each batch opens (`lease_leadership.rs` `open_batch`, before any write, rollback on failure). The guard's checks join that check, leadership is given up at the next batch opening, and the accepted window is a running batch plus the wait for the next one; the criterion says so |

## Parity amendment (2026-12-07)

The bundle was amended so that the Kubernetes migration gives the gateway the same or better capability than its legacy setup. Inputs: the audit of the legacy setup (45 rows), the parity decisions P-D1 to P-D10 and the org stories S16.14 to S16.18, S36.x and the stories they name.

- New: Stories 16.14 (post-deploy gate, 4 days), 16.15 (access-decision archive, 3), 16.16 (availability alerts and dashboard, 2), 16.17 (replicas, autoscaler decision, pod and edge-pod loss, 1), 16.18 (scheduled Kafka state check, 1); GW-FR-28 to GW-FR-35, GW-NFR-12 to GW-NFR-14; ADR 0037; success criteria SC-10 to SC-13; findings IR-19 to IR-26; decision D-2; open questions Q-6 to Q-9; gaps G-I and G-J; risks 7 to 10.
- Changed: Stories 16.2, 16.3, 16.4, 16.8, 16.10, 16.11, 16.13 and the Q-2 and D-1 statements, which D-2 replaces.
- The delivery test gate has three layers (publish precondition on the exact commit, test verify Job as a pre-promotion analysis, prod post-sync smoke as a canary step that aborts and rolls back) and a nightly profile.
- A parity trace table of 45 rows and a table of 14 legacy test lanes with their binding equivalents are in `implementation-readiness.md`.

Counts after the amendment: 4 epics, 28 stories, 100 tasks, 107 criteria; 35 FR, 14 NFR; Epic 16 is 59 engineer-days (48 + 11), the E5, E25 and E26 slices 11, total 70. Story ids ascend; the only dependency that points to a later id is 16.11 on 16.14, and the graph has no cycle.

An independent review of the amended bundle was done on 2026-12-07; the readiness verdict is ready, with Q-9 deferred to the org plan. The repository documentation gates do not cover `specs/**`; the bundle files were formatted with the repository formatter at version 3 (result below), and nothing was committed, pushed or posted.

## Artifact sha256 and sizes

Recorded after the parity amendment and the formatter run. This file's own hash is not listed because it would change it.

| File                          | sha256                                                           | Lines |
| ----------------------------- | ---------------------------------------------------------------- | ----- |
| `research.md`                 | 2018bb3537bcb10561d38a4d6888d35cc9984014f30c05d1d0f78d6cd165de73 | 128   |
| `product-brief.md`            | 13ebe8e9f7a4571c6f85c2dea91568091c3c4664a563f4514b41c4218364750c | 56    |
| `prd.md`                      | b209a7de3506830ba6fb7f335a733514dfd07a1835b82aac25698ada7bd52521 | 95    |
| `architecture.md`             | 912acae1a8d52a5a754750a06fd5041559f59cf76e4eecd7c9cf39f097da78e4 | 212   |
| `epics.md`                    | b2d99f9798ba8075b861369852348ef8c02343e4947a6a4a7004e48f9fb3ffaa | 662   |
| `implementation-readiness.md` | 046857e73c08f86086f5fc491d3cabb5fb0bd13a71682b3b7677d282502c376b | 240   |
