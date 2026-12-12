# Run summary: planning bundle for issue #29

- Bundle directory: `specs/29-k8s-migration/`
- Issue: VilnaCRM-Org/api-gateway-service#29, "Run api-gateway-service on Kubernetes" (org E16), plus the gateway slices of org E5, E25 and E26.
- Org source: `specs/issue-307-k8s-native-platform/` in VilnaCRM-Org/bootstrap-infrastructure#311.
- Kind of run: planning only (amended on 2026-12-07 for capability parity with the legacy setup, and on 2026-12-12 for review rounds 7 and 8 and the hosting decision of the org plan, version 1.3); no production code, test, configuration, protected file or steering file changed.
- Next step: `/rs-sdlc-implement` per story, in the delivery order of `architecture.md`.

## Stages run

1. Brief and plugin contract read (`/rs-sdlc-plan`, `bmad-autonomous-planning` of the plugin and of the repository; repository rules win).
2. Evidence read from code: SQS use, TLS listener, PROXY v2, certificate reload, config gates, `iam-bootstrap`, metrics, migrations, deploy manifests, ADRs 0019, 0027 to 0031, Bats suites, `protected-config.toml`; the issue body through `gh api`.
3. Wrote `research.md`, `product-brief.md`, `prd.md` (27 FR, 11 NFR at that time; 35 FR and 14 NFR after the parity amendment), `architecture.md`, `epics.md` (4 epics, 23 stories, 72 tasks, 57 criteria at the worker's commit, 64 after the independent review), `implementation-readiness.md`, this file.
4. Self-check loop of the plugin skill (round 1 found nothing structural; the content cross-check found the findings listed in `implementation-readiness.md`, fixed in round 2).
5. Independent readiness review (at the earlier round): done on 2026-12-06 by a reviewer that did not write the bundle. It verified the code claims, found 2 BLOCKING, 9 MAJOR and 7 MINOR findings, fixed all but two accepted MINOR ones in the bundle files, auto-answered Q-2 (decision D-1, overridable) and listed 14 findings for the org epics (`implementation-readiness.md`). Verdict: ready.

## Assumptions

> Assumption: SQS is removed directly, because the gateway uses it only for a readiness probe through a client factory, with no publisher (`research.md` 2.2).
> Assumption: ADR 0028 "no proxy on the hot path" is read as no proxy that terminates TLS or reads requests; an L4 forwarder is allowed, as the AWS NLB was (ADR 0033, `architecture.md`). On the hosting of 2026-12-12 Cloudflare ends the users' TLS, so ADR 0033 amends the invariant instead: a proxy is on the hot path and the controls that stand in for it are the trusted
> client-address header, the NetworkPolicies and the gateway's own authorisation and rate limiting; the L4 reading stays for the PROXY v2 client switch.
> Assumption: the mesh listener and mesh namespace are dropped (Q-1); the namespace becomes `api-gateway`.
> Assumption: the access-decision store moves to VictoriaLogs; the audit-lane retention follows decision D-2 (parity decision P-D3: hot store 3 and 2 days, archive 365 days for the access lane and 400 days for the audit lane), which supersedes the earlier D-1; the audit-lane export path is Q-7.
> Assumption: a `single-broker` Kafka gate level is added (ADR 0035) because the one-broker test environment cannot satisfy `enforce` (RF 3, min ISR 2); prod runs three brokers and keeps `enforce`.
> Assumption: the gateway reads the client address from a header whose name is a setting (`GATEWAY_CLIENT_ADDRESS_HEADER`), so the plan does not depend on the name that the edge ADR (org S26.5) fixes.
> Assumption: the export driver that backfills the access-decision archive is a script of this repository (`scripts/ops/archive-export.sh`) that the pipeline's schedule calls; the interface is agreed with the owner of org S36.15 before Story 16.15 starts.
> Assumption: dead letters stay in PostgreSQL (Q-5); route files move to the user-service repository (Q-4).
> Assumption: Epic 5 stories stay repo-local and independent, because ids ascend and cannot depend on later 16.x stories.
> Assumption: where the gateway's cost differs from the org estimate (org E16 now 57 days, plan Epic 16 60 after review round 11, plus 11 days of E5, E25 and E26 slices, total 71) the delta is recorded per story and escalated to the org plan; the three extra days of Stories 16.14, 16.15, 16.5 and 16.18 are open question Q-9.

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
| Repository doc gates                                                                                | not run: `specs/**` is excluded from markdownlint, the formatter check, typos, `check-docs` and `check-invariants`; markdownlint-cli2 is not installed                                                                                                                                                 |
| Parity amendment checks (2026-12-07)                                                                | 28 stories, 28 `Depends on:` lines, 100 tasks, 107 criteria counted by script; 35 FR and 14 NFR; sums 4+2+3+6+6+4+6+4+3+3+2+3+2 = 48, 48 + 4 + 3 + 2 + 1 + 1 = 59, 7 + 1 + 3 = 11, 59 + 11 = 70; dependency graph acyclic, one edge to a later id (16.11 on 16.14); no forbidden names found by search |
| Formatter check from a scratch directory with `--ignore-path /dev/null`                             | the repository root ignores `specs/`, so the check ran from outside it; all seven files pass `--check` with the default configuration of the formatter                                                                                                                                                 |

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

## Review round 7 (PR #31)

Four bot review comments (five findings) were checked against the text. Counts after the round, with the hosting alignment below: 118 criteria (was 107), 104 tasks (was 100), 28 stories; review round 8 below changes them to 124 and 107.

| Comment id | File                                            | Verdict | What changed                                                                                                                                                                                                                                                                                                    |
| ---------- | ----------------------------------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 4896667603 | `epics.md` (Story 16.3, ephemeral-install gate) | VALID   | The gate needed the hook Jobs that Story 16.8 creates, and 16.8 depends on 16.3. Round 7 moved the whole gate into 16.8; review round 8 corrected that: the install target `chart-k3d-test` stays in Story 16.3 as T16.3.8 and only the hook assertion is T16.8.3 of Story 16.8 (org dependency S36.32 in both) |
| 4896667618 | `epics.md` (Story 16.18), `prd.md`              | VALID   | GW-FR-34 asks for a state check that does not go stale. Round 7 had the weekly platform drill start the Job; round 8 found that the org drills restore only PostgreSQL on the rehearsal cluster, so a gateway-owned weekly CronJob in test resyncs the live test topic and runs the check (stale after 9 days)  |
| 4896667618 | `epics.md` (T16.14.1)                           | VALID   | The verify image copied only `scripts/verify/`, so the `kafka-state-check` Job had no script; `scripts/drill/kafka-restore-check.sh` is copied into the image and the placement table names it                                                                                                                  |
| 4896667613 | `epics.md` (T16.15.2)                           | VALID   | The export of the previous day skipped a failed day. It is now a backfill from the oldest missing day of the hot window that stops at the first failed day and never overwrites a locked object; the store-based HTTP path stays; tests cover D failing then succeeding and D failing while D+1 would succeed   |
| 4896667607 | `epics.md` (T16.14.2 and its criteria)          | VALID   | The verify Job calls `iam-control` on 8081 and the gateway on 9091, 9092 and 8443, but default deny admitted only the gateway and route-register pods. The namespace and pod labels are named, `values-test.yaml` carries explicit rules (GW-FR-9) and a positive connection test sits beside the denial checks |

## Review round 8 (independent review of the hosting round)

An independent review of the round 7 text blocked it. Ten findings were checked against the text and the code and all are valid; they are IR-34 to IR-43 in `implementation-readiness.md`. Counts after the round: 107 tasks, 124 criteria, 28 stories.

| Finding | File                                    | What changed                                                                                                                                                                                     |
| ------- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| IR-34   | `epics.md` (Stories 16.3, 16.8)         | `chart-k3d-test` (T16.3.8) installs the chart in Story 16.3; T16.8.3 adds the hook assertion; the tasks of Story 16.8 are numbered by position                                                   |
| IR-35   | `epics.md`, `prd.md`, `research.md`     | Q-8 redecided: the org drills restore only PostgreSQL on the rehearsal cluster; a gateway-owned weekly CronJob resyncs the live test topic; stale after 9 days; no S22.3 dependency (O-21)       |
| IR-36   | `epics.md` (T16.15.2)                   | The backfill starts at the oldest missing day of the hot window and stops at the first failed day; the alert stays active while any day is missing; two new tests                                |
| IR-37   | `epics.md`, `prd.md`, `architecture.md` | Trusted peers are exempt from the per-address accept cap, the per-subject cap of 32 and early retirement; per-client limits are request rate and in-flight count; a testable criterion; ADR 0033 |
| IR-38   | `epics.md`, `prd.md`                    | Ingress, egress, labels and ServiceAccounts of the verify Job, the `verify-nightly` Jobs and the `kafka-state-check` Job                                                                         |
| IR-39   | `epics.md`, `architecture.md`           | Verify and smoke pods are an explicit trusted exception; the k3s policy controller is a stated dependency; node and `hostNetwork` traffic from `cni0` is a recorded residual                     |
| IR-40   | `epics.md` (Story 16.5)                 | The configured header is removed before proxying, whatever its name, with a test                                                                                                                 |
| IR-41   | `epics.md` (T16.15.2)                   | A wrong record count gets a versioned object and a manifest, never an overwrite, and `AccessLogArchiveMismatch`                                                                                  |
| IR-42   | `epics.md` (Story 16.18)                | The stale one-broker text is replaced: prod three brokers at replication factor 3, test one broker                                                                                               |
| IR-43   | `run-summary.md`                        | The id and title changes are listed, the formatter name and the commit statement are removed, the list of legacy references names RDS, the AWS list names the KMS key                            |

Smaller changes: the note O-6 names the trusted-client-address list, and `deploy/prod` is the org ref that promotes to prod and `deploy/verify` the org verify status, both named as the org plan defines them.

## Review round 9

A second independent review blocked the round 8 text. The Kafka backup that Story 16.18 restored from does not exist in the org plan (version 1.3, section 10.6 item 5 and strategy section 3.9 recover `iam.*` topics by replication factor 3 and replay from the producer's database), so the weekly drill resyncs the live test topic (IR-44; round 10 below simplifies the first design). Other
changes: `chart-k3d-test` checks admission and scheduling only, and Task T16.8.3 adds the dependencies and the readiness assertion (IR-45); the archive has no mutable manifest, the highest `vN` of a day is current, a verify pass finds a wrong count and `AccessLogArchiveDayLost` is a separate alert (IR-46); `verify-stub` admits the gateway pods, and the prod smoke Job has DNS
egress and mounts `tls.crt` of `iam-gateway-tls` only (IR-47). Counts: 28 stories, 107 tasks, 124 criteria. The names `deploy/prod` and `main` are names from the org platform design (the ref that promotes to prod, and the default branch), not working branches of this repository.

## Review round 10

The review of round 9 found that the optional `topic` field of the resync was unsafe and too large: the resync moves the global epoch and raises the version floor of the control plane, and the fenced relay has no destination topic. The field, the scratch topics and their Kafka grant are removed. The weekly `kafka-state-check` CronJob resyncs the live test state topic through
the existing resync (Story 7.10), waits for the bulk operation, checks that the `__head` version equals the committed version and runs the `--scheduled` check; this is the org's Kafka recovery path, and test data is synthetic. The Job needs egress to `iam-control` 8081, read access to the live state topic and DNS; the S7.6 dependency is gone and the 9-day stale alert stays.
Counts: 28 stories, 107 tasks, 124 criteria.

## Review round 11

Seven review comments (six findings) and four carried nits were checked against the text; all six findings are valid and are IR-48 to IR-53 in `implementation-readiness.md`. Open choices took the conservative option and are recorded here. Counts: 28 stories, 108 tasks (Story 16.5 gains one task), 127 criteria (Story 16.18 gains three, the two criteria that move from
Story 26.1 to Story 16.5 net out); the graph is acyclic.

| Finding                | File                                                         | What changed                                                                  |
| ---------------------- | ------------------------------------------------------------ | ----------------------------------------------------------------------------- |
| 4896954966             | `architecture.md`, `epics.md` (T16.2.5), `prd.md` (GW-FR-28) | Gate passes before the release image is pushed or signed                      |
| 4896954971             | `epics.md` (T16.14.5), `architecture.md`                     | Handshake and chain in-cluster only; external probe lists public `GET` routes |
| 4896954976             | `epics.md` (T16.15.2, criteria)                              | `--verify` compares fully retained days; the cut day is flagged `partial`     |
| 4896954982, 4896954987 | `epics.md` (Story 16.18), `prd.md`, `research.md`            | Anchor freshness only; report on stdout; no external egress                   |
| 4896954991             | `epics.md` (Stories 16.5, 26.1), `prd.md`, `architecture.md` | Header variant moves to Story 16.5, which depends on 26.1                     |
| 4896954995             | `implementation-readiness.md` (O-22)                         | Manifest request removed; the highest versioned object wins                   |

Detail of the changes. The gate passes before the release image is pushed or signed; `make ci` builds its own test image, never pushed or signed, and keeps the image scan, Schemathesis on the production image and the smoke load test. The external probe set lists only the public `GET` routes of `probes.routes`, with no `/ping` (the probe port). The verify pass compares
fully retained days only. Held anchors stay with the external pipeline and its verifier (`docs/operations.md`, step 5); the state-check Job checks only that a fresh `iam.security_audit.anchored` event arrives, through a READ grant on `iam.events.v1` with its own group. The header variant of the fixture and its two criteria move to Story 16.5; the only later-id edges
are 16.11 to 16.14 and 16.5 to 26.1.

Carried nits: Story 16.18 resyncs once per run (the `--scheduled` mode starts no resync of its own); the stray line breaks of Story 16.18 and the two other places in `prd.md` and `research.md` are joined; the diagram line of `architecture.md` has an even indent; the list item of `product-brief.md` is one line with its second sentence as a paragraph. Conservative
choice: the anchor comparison is deferred to the pipeline's verifier because nothing documents an interface that gives a Job the held anchors. Hosting check against the org plan version 1.3 (section 10.6): Contabo three-node k3s, `-test` namespaces, Cloudflare Tunnel and R2 hold; every remaining EKS, NLB, EC2 or Route 53 mention is marked legacy; no change was needed.

## Review round 11, pass 2

The independent review blocked the committed round 11. Fixes:

- Task count: 108, because Story 16.5 gains one task (the header variant of the fixture).
- The state-check Job has no external egress: no external-egress label, no object-store rule, no token. Its egress is `iam-control`, Kafka 9093 and DNS under default deny, and the denial test covers public 443 and 587. The report is one JSON line on stdout, collected by the platform log collector; a long-lived copy, if needed, uses the platform's existing log archive
  path. The unsourced claim of a reports prefix for this Job is removed.
- Story 16.18 depends on Story 16.4 and Story 5.6, adds a test-only principal to the principal fixture and updates the Story 5.6 invariant; the equality rule with the prod values still holds.
- The cut archive day is `partial` only when the store count is at most the archived count; a greater store count is a mismatch (test row added).
- Story 26.1: the org harness proves the header path with a plain echo backend in P0, so 26.1 stays at 1 day; Story 16.5 is 6.5 days and Story 16.18 is 1.5 days. Epic 16 is 60 days and the repository total 71.
- The anchor-freshness wait of the `--scheduled` step is the same check as the Job's read of `iam.events.v1`.
- The independent-review condition also lists 16.2, 16.14, 16.15 and 26.1; the layer table, the readiness rows and the table above are shortened, with the detail moved to prose.

## Parity amendment (2026-12-07)

The bundle was amended so that the Kubernetes migration gives the gateway the same or better capability than its legacy setup. Inputs: the audit of the legacy setup (45 rows), the parity decisions P-D1 to P-D10 and the org stories S16.14 to S16.18, S36.x and the stories they name.

- New: Stories 16.14 (post-deploy gate, 4 days), 16.15 (access-decision archive, 3), 16.16 (availability alerts and dashboard, 2), 16.17 (replicas, autoscaler decision, pod and edge-pod loss, 1), 16.18 (scheduled Kafka state check, 1); GW-FR-28 to GW-FR-35, GW-NFR-12 to GW-NFR-14; ADR 0037; success criteria SC-10 to SC-13; findings IR-19 to IR-26; decision D-2; open questions Q-6 to Q-9; gaps G-I and G-J; risks 7 to 10.
- Changed: Stories 16.2, 16.3, 16.4, 16.8, 16.10, 16.11, 16.13 and the Q-2 and D-1 statements, which D-2 replaces.
- The delivery test gate has three layers (publish precondition on the exact commit, test verify Job as a pre-promotion analysis, prod post-sync smoke as a canary step that aborts and rolls back) and a nightly profile.
- A parity trace table of 45 rows and a table of 14 legacy test lanes with their binding equivalents are in `implementation-readiness.md`.

Counts after the amendment: 4 epics, 28 stories, 100 tasks, 107 criteria; 35 FR, 14 NFR; Epic 16 is 59 engineer-days (48 + 11), the E5, E25 and E26 slices 11, total 70. Story ids ascend; the only dependency that points to a later id is 16.11 on 16.14, and the graph has no cycle.

An independent review of the amended bundle was done on 2026-12-07; the readiness verdict is ready, with Q-9 deferred to the org plan. The repository documentation gates do not cover `specs/**`; the bundle files were formatted with the repository formatter configuration (result below).

## Hosting alignment (2026-12-12)

The org plan moved to version 1.3 (decision of 2026-12-12, section 10.6 of its migration strategy): one HA k3s cluster on three Contabo Cloud VPS 8 servers in the EU with embedded etcd and flannel `wireguard-native`, test and prod as namespaces with the suffix `-test`, a rehearsal node in a second region, Cloudflare Tunnel (cloudflared) as the only public entry with a ClusterIP
edge, the client address from `CF-Connecting-IP` admitted only from the `cloudflared` namespace to the edge and from the `edge` namespace to the gateway, cert-manager DNS-01, `local-path` storage on NVMe, backups to Cloudflare R2, a weekly restore drill, and AWS reduced to SES, the state bucket and KMS key, Budgets, EventBridge, CloudTrail and Access Analyzer. This bundle was
aligned in the same round. Ids: story ids and requirement ids are unchanged; the titles of Story 16.5 and Story 16.11 changed; Task T16.3.8 is in Story 16.3 again (round 7 had moved it to T16.8.1; round 8 put the install target back and added T16.8.3 for the hook assertion), and the tasks of Story 16.8 are now numbered T16.8.1 to T16.8.6 by position.

- Client address and rate-limit keys: the gateway trusts no forwarded header today, so Story 16.5 adds `GATEWAY_CLIENT_ADDRESS_HEADER` (honoured only from a peer inside `GATEWAY_PROXY_TRUSTED_CIDRS`, which holds the cluster pod CIDR as a coarse second check; the edge overwrites the header from `CF-Connecting-IP` and the NetworkPolicies are the boundary), keeps PROXY v2 as a
  client switch, and exempts trusted peers from the three connection rules that assume one client per connection (the per-address accept cap, the per-subject connection cap and early retirement), sizing the pool for the edge and limiting per client by request rate and in-flight count on the header address (GW-FR-10, ADR 0033).
- TLS: users' TLS ends at Cloudflare; the gateway serves an origin certificate (DNS-01, Cloudflare solver) to the edge, reloaded on renewal (GW-FR-11, Story 16.6); every host named here (`api`, `verify`, `shadow-api`) is a first-level host under Cloudflare's Universal certificate; the tunnel probe replaces the passthrough probe (Story 16.11, `scripts/probe/tunnel.sh`) and the
  origin chain is checked from inside the cluster (T16.14.5).
- Platform: prod Kafka has three brokers (`enforce`), test one (`single-broker`, values-test only); the standalone Valkey has a replica and Sentinel (Sentinel form of the URL, Story 5.1); PostgreSQL is the three-instance `pg` cluster (failover test in Story 16.8); the namespaces are `api-gateway` and `api-gateway-test`; edge-pod loss through the tunnel replaces the two-record
  DNS drill (Story 16.17); the archive is the locked `log-archive` bucket on Cloudflare R2 (Story 16.15); the chart owns no volume and no cloud load balancer value (GW-NFR-6).
- References to EKS, the NLB, EC2 and Route 53 that remain describe the legacy state: the current-state column of `architecture.md`, the recorded review of the legacy manifests in `implementation-readiness.md`, the legacy `aws-load-tests` tool, the retired Bats counts and the RDS assumption of Story 16.12 (the legacy state of the database). No bundle text assumes an AWS load
  balancer, an AWS volume, CloudFront or Route 53 for the target.
- Deviation from the org plan: org S16.11 says that the certificate chain a client sees is the gateway's; behind Cloudflare it is Cloudflare's, so the probe checks the client address and the origin chain is checked in the cluster (finding O-19). Findings O-20 to O-23 go to the org owners.
- Parity rows GW-P-24, GW-P-25, GW-P-26, GW-P-35, GW-P-36 and GW-P-39 and the readiness finding IR-26 changed text only; the audit verdicts and the 45-row count are unchanged (the three residuals are narrowed, as in the org parity matrix).

Counts after this round and review round 8: 4 epics, 28 stories, 107 tasks, 124 criteria (the pointer sentence of Story 16.3 is not a task); 35 FR and 14 NFR; Epic 16 stays 59 engineer-days and the repository total 70 (Story 5.1 may need half a day more for the Sentinel test and is re-estimated when it starts). The dependency graph is acyclic: T16.3.8 needs no hook Job and
Story 16.3 has no dependency on 16.8, T16.8.3 only extends the install target of 16.3, and the only edge to a later id is still 16.11 on 16.14. Findings IR-27 to IR-43 are in `implementation-readiness.md`.

The documentation gates of the repository do not cover `specs/**`, so the bundle files were checked with the formatter of the repository configuration from a scratch directory with `--ignore-path /dev/null`; `--check` passes for all seven files.

## Review round 12

One review finding on Story 16.15 (Task T16.15.2) was checked against the text and is valid. The verify pass wrote a new archive version when a cut day (partly retained by the hot window) had a store count greater than its archived count. The store may already have lost earlier records of that day, and retrieval takes the highest `vN`, so the new object could replace a more complete archive.

- Rule: every version write holds every record of the highest existing version (by record id). `--verify` writes `v(N+1)` only when the union of the highest `vN` and the store records is a strict superset of `vN`, never from the store or a partial export alone. A cut day with a greater store count raises `AccessLogArchiveMismatch` and gets the merged version.
- Pass 2: a full day or a cut day with a store count at most the archived count and nothing to add gets no version (the full day raises the alert); the operator step for the cut day is removed; a test row for the lower-count full day is added.
- Changed: `epics.md` (T16.15.2 text, its test list and the matching acceptance criterion) and `implementation-readiness.md` (IR-50 row, O-22). `prd.md`, `architecture.md` and `research.md` state no version-write rule, so they are unchanged.
- Test rows added to the T16.15.2 test list: cut day with a greater store count (merged version, alert raised) and full day with a lower store count (no version, alert raised). It sits in the existing criterion, so the counts stay 28 stories, 108 tasks and 127 criteria.

## Review round 13

Two review findings (comments 4897314290 and 4897314293) and six carried nits were checked against the text. Both findings are valid. Of the nits, four are applied and two were already satisfied by the current text.

- Comment 4897314290 (`epics.md`, T16.15.2 and its criterion): the version rule is decided by the union, not by the counts. A cut day whose store count is at most its archived count but whose union still adds records (archive {a,b}, store {b,c}) gets `v(N+1)` with the full union and raises `AccessLogArchiveMismatch`; the alert fires whenever the union adds records.
  No version is written only when the union adds nothing. The first clause of the criterion now reads "whose archive lacks records that the store holds", and the test list names the equal-count case. `implementation-readiness.md` IR-50 now reads: every new version is a superset of the highest one; the cut day is `partial` when nothing is added.
- Comment 4897314293 (`epics.md`, Stories 5.6, 16.4 and 16.18): the principal fixture carries the `environments` of each principal. `values-prod.yaml` equals the prod-filtered set and `values-test.yaml` the test-filtered set; `kafka-state-check` is test-only. The Story 16.4 criterion has one clause per environment, so the counts stay 28 stories, 108 tasks and 127 criteria.
- Nit 1 (second resync in Story 16.18): already satisfied. Step (4) `--scheduled` starts no resync of its own and takes the bulk operation of steps (1) and (2); no change.
- Nit 2: the `__head` read of Story 16.18 is stated as a partition-assignment read with no consumer group.
- Nit 3: the stray line breaks of Story 16.18 are joined (header paragraph, T16.18.1, T16.18.2 and the criteria); lines are re-split at sentence ends, none above 400 characters.
- Nit 4 (odd left padding): already satisfied. No line of the seven files has an odd left padding, so `architecture.md` and `product-brief.md` are unchanged.
- Nit 5: the effort delta against org E16 is three days (16.14 +1, 16.15 +1, 16.5 +0.5, 16.18 +0.5). Updated in Q-9 of `research.md`, `implementation-readiness.md` (two places), `architecture.md` and the assumption at the top of this file.
- Nit 6: T16.18.2 no longer implies a long-lived copy. The Vector archive carries only edge, WAF, gateway-decision, k3s audit and auth audit logs; the 2-day test retention is enough because the durable record is the alert-bridge issue excerpt and the figures of T16.18.3.

### Round 13 follow-up (independent review)

Three findings of the independent review were checked and are valid. `epics.md` (T16.15.2, its test list and the criterion) is corrected as follows.

- `--verify` computes the union for every day of the hot window, full or cut, whatever the counts; the count comparison is no longer a trigger. "With a differing count" is removed from the rule and from the test row.
- A fully retained day raises `AccessLogArchiveMismatch` only when its store count is lower than its archived count or its union adds records. A healthy full day whose records equal the archive writes no version and raises no alert.
- Test rows added: the full day with equal counts (archive {a,b}, store {b,c}) gets `v(N+1)` and the alert; the healthy full day gets no version and no alert. The criterion gains a clause for the healthy day, so the counts stay 28 stories, 108 tasks and 127 criteria. IR-50 still agrees.
- Long lines of the round are split at sentence ends; no added line exceeds 400 characters.

## Review round 14

Four review findings on `epics.md` (comments 4897613263, 4897613266, 4897613269 and 4897613273) were checked against the text. All four are valid.

- 4897613263 (Story 16.4): the story uses the principal fixture that Story 5.6 creates and depended only on 16.3. It now depends on 16.3 and 5.6. Story 5.6 is in P1 and the 16.x stories follow the 5.x stories, so no wave and no critical path moves; O-17 records the dependency.
- 4897613269 (T16.18.1, step 3): the relay may publish the last chunk after the bulk operation is `completed`. The Job now polls `__head` every 5 seconds for at most 120 seconds and ends 1 with the gap only if the version still differs when the bound expires. The criterion names the bounded wait. The anchor wait of step 4 is unchanged and starts from the offset recorded before step 1.
- 4897613273 (Stories 16.7 and 16.18): `iam-bootstrap --principal` seeded every principal with `route-registrar`, which has no resync grant. A repeatable `--role <name>=<role>` now selects a role from the closed set `route-registrar` (the default) and `policy-drill`.
  `policy-drill` holds only the permissions to start a policy resync, to read its bulk operation and to read the policy status that the Job polls; a review of the first commit found the status read missing, and the bootstrap test now asserts it.
  `iam-drill` is seeded with it, and a bootstrap test asserts the exact permission set of each role and that an unknown role exits 1.
- 4897613266 (T16.15.2): a day whose first object is written after the hot window has cut into it holds only the surviving records and matched the store, so the union rule marked it healthy or `partial`. Now such a day raises `AccessLogArchiveDayLost` and stays lost until acknowledged; `partial` applies only to a cut day archived before the cut.
  Full days first exported before the cut are unchanged. A test row and the criterion cover it.
- Added rows IR-54 (late first object), IR-55 (drill role) and IR-56 (head wait) to `implementation-readiness.md`; IR-50 stays valid because every later version is still a superset of the highest one.
- Counts are unchanged: 28 stories, 108 tasks and 127 criteria, because every change extends an existing task or criterion.

## Review round 15

Four review findings (comments 4897936517, 4897936510, 4897936504 and 4897936501) were checked against the text. All four are valid; they are IR-57 to IR-59 in `implementation-readiness.md`.

- 4897936517 (Stories 16.4 and 16.18): Story 16.4 expected `kafka-state-check` in the test-filtered fixture, but Story 16.18, which depends on 16.4, adds it. The expectation now sits in Story 16.18; Story 16.4 keeps its prod-filtered check unchanged and the four retired principals in the test set. No other criterion of Story 16.4 needs the principal. O-17 names the ordering.
- 4897936510 (T16.15.2): nothing examined a day that had left the hot window. The story now keeps two write-once objects per lane, `<lane>/_state/started` (`archive_started_on`) and `<lane>/_lost/<day>`, because the lock refuses a mutable record. The watermark is derived from them.
  Each run checks every day from watermark+1 to the day before the hot-window start, fires `AccessLogArchiveDayLost` once per lost day and writes the marker; days before the start never alert. A late first object also gets its marker, which extends the round 14 design. Criteria and test rows were added inside existing bullets.
- 4897936504 (Stories 16.7 and 16.18): the handlers of the bulk-operation read ignore the caller, so the read is catalogue-wide. The text no longer says "its": the drill principal is an internal service account with the same read as operators, and a requester-scoped read is out of scope.
- 4897936501 (`architecture.md`): the `policy-drill` grant lists the bulk-operation read.
- Counts are unchanged: 28 stories, 108 tasks and 127 criteria, because every change extends an existing task or criterion.

## Review round 16

An independent review of round 15 found three must-fix items and three should-fix items. All six were checked against the text and are valid; the new findings are IR-60 to IR-63 in `implementation-readiness.md`.

- The count line of the findings table was recounted: IR-27 to IR-59 hold 33 findings (20 MAJOR, 13 MINOR), and with IR-60 to IR-63 the table holds 37 (22 MAJOR, 15 MINOR).
- T16.15.2: the lost-day alert state is derived from the markers. Each run writes `<lane>/_lost/<day>` first and exports the gauge `archive_lost_days`, the lost markers with no `<lane>/_ack/<day>` object. `AccessLogArchiveDayLost` fires while the gauge is above 0, a second run writes no new marker, and the alert stays until the runbook step writes `_ack`.
  A crash before or after the marker neither duplicates nor drops the alert.
- The scan runs from max(`archive_started_on`, today minus `retentionDays` plus 1, watermark plus 1) to the day before the hot-window start. `_state/started` is kept for the life of the lane and rewritten create-only if missing; markers and acks keep at least the lane's retention.
- `started` is written create-only at the first attempt, before any export. Every `started`, `_lost` and `_ack` write is a conditional create-only write: "already exists" is success followed by a re-read, and a lock refusal of a second write is not a run failure.
- Stories 16.7 and 16.18 name both the rule-table action `bulk_operation.read` and the catalogue key `rest:iam:GET /api/bulk-operations/{id}`.
- Test rows and the criterion were extended inside existing bullets, so the counts stay 28 stories, 108 tasks and 127 criteria.

## Artifact sha256 and sizes

Recorded after review round 16, of 2026-12-12 and the formatter check. This file's own hash is not listed because it would change it.

| File                          | sha256                                                           | Lines |
| ----------------------------- | ---------------------------------------------------------------- | ----- |
| `research.md`                 | 02193bf80c0d35be397c0320b850caf2dd925330a938ae4d47b043ce5054540c | 140   |
| `product-brief.md`            | 6307f11a55f36ac663f0336183c6c4fe0e27650b4cc706ecf5b933596083e96f | 60    |
| `prd.md`                      | c4724a1c2fca10a53333b91ce5d7794e19fa3209ad2f0daf85bf2210c5cbba70 | 123   |
| `architecture.md`             | f3ecf9530d59ffb7ce9eb20db559325c6a907bf13c0457d529ced73ecd30dca5 | 254   |
| `epics.md`                    | 3b0bbb1436dc285420d1735cab9574edd4dcdb6f7c5a83761637e973312c8094 | 835   |
| `implementation-readiness.md` | ec40c1fc72ceb733ea99c5e45ebcb12a41a8a482c3efc88758685e95636da668 | 329   |
