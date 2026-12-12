# Epics: run api-gateway-service on Kubernetes (issue #29)

The story ids are the ids of the org plan (`specs/issue-307-k8s-native-platform/epics.md` in VilnaCRM-Org/bootstrap-infrastructure#311): Epic 16 is org E16 and owns this repository's issue; Epics 5, 25 and 26 hold the gateway slices of org E5, E25 and E26. Each story names its org story, its sizing against the org estimate, the requirements of `prd.md`, the concrete tasks, and
the gates by their `make.*` key (new targets of `make/service.mk` are named in prose). `**Depends on:**` lists earlier stories of this bundle only; org dependencies on other repositories are in the `**Org dependencies:**` line. Delivery order follows the org phases, see `architecture.md` "Delivery order and sizing". Story 16.13 was proposed by this bundle and is now org story
S16.13. Stories 16.14 to 16.18 mirror org stories S16.14 to S16.18 of the parity amendment of 2026-12-07 (org epic E36, decisions P-D1 to P-D10); tasks that this amendment adds, and all tasks of Story 16.8, use numbered ids in the org style (`T16.14.1`, `T16.8.1`); older tasks stay plain bullets. The story order is checked as a graph, not by id: Story 16.11 depends on Story
16.14, as org S16.11 depends on org S16.14, and Story 16.14
is delivered before it. This bundle follows the hosting decision of 2026-12-12 (org plan version 1.3, section 10.6): one k3s cluster on three Contabo Cloud VPS 8 servers in the EU, test and prod as the namespaces `api-gateway-test` and `api-gateway`, Cloudflare Tunnel (cloudflared) as the only public entry, `local-path` storage on the node NVMe and no AWS compute. A mention of
EKS, an NLB or EC2 describes the legacy state and says so.

## Epic 5: Gateway slices of the Kafka and Valkey platform contracts

Org E5 (issue VilnaCRM-Org/bootstrap-infrastructure#317) owns the platform; these stories prove the gateway's side of each contract and add no platform code.

### Story 5.1: Valkey ACL user limited to the `rl:` prefix

Org story S5.1; 1 day; GW-FR-21. The gateway writes only keys named `rl:{policy_id}:{key_hash}` (`valkey_rate_limit_store.rs`), so the org ACL prefix fits; the story proves the ACL command set and keeps the issue's rule of no Valkey code change.

**Tasks:**

- Give the compose Valkey an ACL file with the user `rl` (`~rl:*`, no `@dangerous`, the scripting commands) and wire `RATE_LIMIT_STORE_URL` with a username; derive the minimal command list from the integration test, then record it in `docs/operations.md` for the platform's ACL entry.
- Integration test in `iam-infrastructure` against that Valkey: every GCRA script call works; a command on `us:x` is `NOPERM`, counted as a store failure, and the breaker and the conservative local limit take over.
- Configuration test: a URL with user and password parses and neither is echoed in a problem.
- Sentinel form: the standalone Valkey of prod has a replica and three Sentinel processes (org strategy 3.3), so the prod values give `RATE_LIMIT_STORE_URL` in its Sentinel form, which the store already supports (`research.md` 2.6); this is a value and a test, not code: an integration test against a primary, a replica and a Sentinel in compose shows that the store follows a
  failover to the replica and that the breaker closes again.

**Acceptance Criteria:**

- **Given** a Valkey whose only user is `rl` limited to `~rl:*`, **When** the gateway store evaluates rate policies, **Then** every call succeeds and no command outside the recorded list is used.
- **Given** the same user, **When** a command touches the key `us:probe`, **Then** Valkey answers `NOPERM` and the store reports a failure without a panic or a hang beyond `RATE_LIMIT_STORE_TIMEOUT`.
- **Given** a Sentinel-form URL and a failover of the primary to the replica, **When** requests continue, **Then** the store reaches the new primary within the breaker's open duration and the Valkey limits apply again, with no change to the Valkey code.

**Gates:** `make.integration_tests`, `make.unit_tests`, `make.tests_with_coverage`.

**Depends on:** none

### Story 5.2: Event envelope conformance

Org story S5.2; 2 days; GW-FR-22. The gateway produces `iam.events.v1` and consumes `user.events.v1`; both must follow the org envelope and stay compatible with N and N-1.

**Tasks:**

- Generate sample events from the real producer and consumer code into `tests/fixtures/events/*.json` (a test fails when the fixtures differ; a make target regenerates them), one per event type, so the org schema lint in bootstrap's `service-ci.yml` can validate them.
- When the org schema (`contracts/event-envelope/`) is merged, diff its required fields (UUID v7 event id, key equals aggregate id, schema version) against the fixtures and list each difference; additive changes only.
- Consumer compatibility test: `user.events.v1` messages in the current and the org envelope shape apply identically (session revoked, cut-off, deleted).

**Acceptance Criteria:**

- **Given** the generated fixtures of `iam.events.v1`, **When** the org schema lint runs, **Then** every fixture validates, or each difference is a listed additive change with its story.
- **Given** a `user.events.v1` message in the old and in the org envelope, **When** the consumer applies each, **Then** the resulting policy change and receipts are identical.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage`.

**Depends on:** none

### Story 5.3: Topic naming and the owning prefix

Org story S5.3; 1 day; GW-FR-22. The render check of `service-ci.yml` refuses topic names without the service prefix; the gateway's prefix is `iam`.

**Tasks:**

- A unit test over `POLICY_TOPIC`, `EVENTS_TOPIC` and the `user.events.v1` default asserts the rule `<producer-context>.<stream>.v<major>` with a negative table.
- Document in `docs/operations.md` that `iam` is this service's prefix, that `user.events.v1` is foreign and read-only here, and why the consumer keeps its dead letters in PostgreSQL (deviation Q-5 from the retry and DLQ topic convention).

**Acceptance Criteria:**

- **Given** the default topic names of the service, **When** the naming test runs, **Then** both owned topics match the rule and carry the prefix `iam`.
- **Given** a name such as `orders.x.v1` offered as an owned topic, **When** the naming test runs, **Then** it is rejected.

**Gates:** `make.unit_tests`, `make.tests_with_coverage`.

**Depends on:** none

### Story 5.4: Kafka restore drill, gateway state check

Org story S5.4; 1 day, human-run drill; GW-FR-22. After the Kafka cluster is recreated empty (a loss of one node never loses the state topic with replication factor 3 in prod; a restore of the site onto the rehearsal node re-produces the stateful topics from the producers' outbox, org strategy 3.4), the gateway state must be rebuilt from PostgreSQL.

**Tasks:**

- `scripts/drill/kafka-restore-check.sh` (unprotected path): waits for the control plane, captures the restored chain head as the anchor task below describes, calls the resync of the runbook "Resync the policy state" (`POST /api/policy-resyncs`), reads the `Location` of the 202 answer and polls `GET /api/bulk-operations/{id}` until `status` is `completed` (exit 1 when it does not complete before the timeout, because chunks commit as later policy versions and the versions can match before the topic is rebuilt), then polls `GET /api/policy-status` until `publishedVersion` equals `committedVersion` and every pod reports that `appliedVersion` within `FRESHNESS_HARD_BOUND`, and exits 1 with the version gap otherwise.
- Anchor preservation in the drill. The chain-verification endpoint takes at most 100 anchors per request (`MAX_ANCHORS` in `verify_security_audit_chain.rs`, checked by `parse_anchors` in `http/security_audit_event/dto.rs`), so the drill sends the held anchors in batches of at most 100 and counts a chain as valid only when every batch returns `valid`; an `anchor` or `anchor_missing` cause in any batch ends the drill with 1. Planned restore: there is no on-demand anchoring operation (only the maintenance pass every `MAINTENANCE_INTERVAL`, default 10 minutes, anchors the head), so after the write freeze the drill waits at least one `MAINTENANCE_INTERVAL` plus a margin and reads the head `seq` of the chain (`recordsChecked` of a `valid` chain verification, since sequence numbers are gap-free from 1, or the first record of `GET /api/security-audit-events` with one record per page, which lists newest first) and exits 1 unless the external audit pipeline holds an anchor at that `seq`, or an anchor after which every later record is an audit-read record (`security_audit.list`, `security_audit.read` or `security_audit.verify`) of the drill's own principal, because every audit read appends a record to the chain; the restore starts only then, which leaves no unanchored window other than the drill's own reads. Unplanned loss: the drill never reports "no gap" on its own observation of the restored chain, because a rewrite that deleted the records after the newest held anchor and reset the head leaves a chain that verifies and shows only the drill's own reads. It reads the restored head and its pipeline anchors before it calls `POST /api/policy-resyncs`, because the resync appends the audit record `policy.resync` (`docs/operations.md` "Resync the policy state", step 2) that would otherwise look like growth, and the resync of the drill runs only after that capture. It compares the restored head, leaving out the audit-read records the drill itself appended (`security_audit.list`, `security_audit.read` or `security_audit.verify` of the drill principal, at or after the drill start), with independent evidence of the pre-loss head. The source that exists today is the anchors of the external audit pipeline (`docs/operations.md` "Database roles" step 5, ADR 0019), which stop at the last anchor and so cannot show growth after it; the `anchored_seq` of the maintenance-pass log line is not evidence (it is logged at debug level, is not outside the operator's control and stops at the last anchor too); no stored record of the head after the last anchor exists today. This story adds one: the evidence template of every planned drill records the head `seq` and hash that the drill read, stored with the external anchors in the pipeline of "Database roles" step 5 (the template names the location), outside the database owner's control, and that record is the only evidence that can extend coverage, and only for a loss inside the freeze of the drill that recorded it; any later write window makes it stale, and coverage is then `unknown`; an anchor never confirms a pre-loss head on its own, because it cannot show growth after it. When the evidence shows records after the newest held anchor that the restored chain lacks, the drill ends 1 with the distinct reason `unanchored_gap` and the `seq` range. When no independent evidence reaches the pre-loss head, the template records coverage as `unknown` and the drill ends 1 with that reason. In both cases the template records an escalation to the security owner for an explicit, signed-off risk decision (a full rewrite inside the range cannot be detected); the drill is closed only with that sign-off. The drill then waits for the next maintenance pass and checks that the fresh `iam.security_audit.anchored` event reaches the pipeline, and the template records the window. Document it in `docs/operations.md`.
- Add the drill and its evidence template to `docs/operations.md`; state that a restore from a PostgreSQL backup older than the outbox retention (7 days) needs the resync, not the relay; state that events of `iam.events.v1` that consumers had not read when the restore lost them are not republished: the loss of ordinary events is accepted (events are a notification feed and
  consumers reconcile through the management API), and the evidence template records the window lost. The exception is `iam.security_audit.anchored`: an anchor exists only as an outbox row (`maintenance_store.rs` `anchor`), pruned 7 days after publication, and ADR 0019 says the PostgreSQL chain alone cannot detect a fully recomputed rewrite, so an anchor lost before the
  external audit pipeline read it is not recoverable from stored data.

**Acceptance Criteria:**

- **Given** a recreated empty state topic and an intact PostgreSQL, **When** the check runs, **Then** it ends 0 with equal committed and published versions and every pod at that version.
- **Given** an outbox row deleted before the check, **When** it runs, **Then** it ends 1 and names the version gap.
- **Given** a resync whose bulk operation does not reach `completed` before the timeout, **When** the check runs, **Then** it ends 1 without reading the versions.
- **Given** a restore that lost `iam.events.v1`, **When** the evidence template is filled, **Then** it records the lost window and the accepted loss of unread ordinary events.
- **Given** the anchors held by the external audit pipeline, **When** the drill runs after the Kafka restore, **Then** the chain verification with those anchors passes and a fresh anchor reaches the pipeline after the next maintenance pass; **Given** a database whose chain was rolled back behind a held anchor, **When** the drill runs, **Then** it ends 1 with `anchor_missing`; **Given** more than 100 held anchors, **When** the chain is verified, **Then** the drill sends them in batches of at most 100 and no request is refused for its size.
- **Given** a planned restore, **When** the write freeze starts, **Then** the drill waits for a maintenance pass and the restore starts only when the pipeline holds an anchor at the head `seq` or an anchor followed only by audit-read records of the drill's own principal; otherwise it ends 1.
- **Given** an unplanned loss and independent evidence of a pre-loss head that lies after the newest held anchor and is missing from the restored chain, **When** the drill runs, **Then** it ends 1 with the reason `unanchored_gap` and the `seq` range, the head having been read before the resync POST, and the evidence template records the escalation to the security owner and the signed-off risk decision before the drill is closed.
- **Given** no independent evidence of the pre-loss head, **When** the drill runs after an unplanned loss, **Then** it records coverage as `unknown` and escalates, and does not report no gap.
- **Given** the loss happened while the write freeze of a planned drill was still in force, and that drill recorded the head outside the database owner's control, **When** the drill runs after the restore, **Then** a restored head equal to that recorded head (with only the drill's own audit reads after it) does not report `unanchored_gap`; **Given** any write window between the recorded head and the loss, **When** the drill runs after the restore, **Then** coverage is `unknown` and the drill escalates.

**Gates:** `make.integration_tests` (script against compose), the shell lint through `lint-repo`.

**Depends on:** none

### Story 5.5: Valkey loss drill, gateway behaviour

Org story S5.5; 1 day; GW-FR-21. ADR 0027 states the degradation; the drill produces the evidence.

**Tasks:**

- `scripts/drill/valkey-loss.sh`: stop the Valkey, run the smoke load scenario `gateway-proxy`, read the breaker and local-limit metrics from `/metrics`, start the Valkey, wait for recovery.
- Record the results in `docs/operations.md`; no production code change.

**Acceptance Criteria:**

- **Given** Valkey stopped during a smoke load, **When** requests continue, **Then** 0 responses are 5xx, the breaker opens within its documented window and the conservative local limit applies.
- **Given** Valkey started again, **When** the open duration passes, **Then** the breaker closes and the Valkey limits apply again.

**Gates:** `make.integration_tests`, `make.e2e_tests`.

**Depends on:** 5.1

### Story 5.6: Cross-service ACL isolation fixtures

Org story S5.6; 1 day; GW-FR-22. The org isolation tests run per service entry; this story supplies the gateway's single source of truth for its Kafka principals.

**Tasks:**

- `tests/fixtures/kafka-principals.json`: per principal (`iam-control`, `iam-gateway`, `iam-gateway-bootstrap`, `iam-control-probe`) the allowed operations on topics, the transactional id `iam-relay` and the group `iam-control-user-events`, copied from the retired `deploy/platform/strimzi/kafkausers.yaml`.
  Each principal carries the `environments` it applies to (`prod`, `test`): the four retired principals apply to both, and `kafka-state-check` (Story 16.18) to `test` only.
- A unit test asserts the invariants (only `iam-control` writes `iam.*` topics; gateway principals read the state topic only, except the test-only `kafka-state-check` principal of Story 16.18, which also reads `iam.events.v1` with the group `iam-state-check`; nobody but `iam-control` reads `user.events.v1`; no wildcard).
  The chart test of Story 16.4 asserts, per environment, that the principals of the chart values equal the fixture principals filtered to that environment.

**Acceptance Criteria:**

- **Given** the principal fixture, **When** the unit test runs, **Then** the invariants hold.
- **Given** a fixture with a wildcard resource or a gateway principal that can write, **When** the unit test runs, **Then** it fails.

**Gates:** `make.unit_tests`, `make.tests_with_coverage`.

**Depends on:** 5.3

## Epic 16: Run api-gateway-service on Kubernetes

Org E16 (issue VilnaCRM-Org/api-gateway-service#29, 18 stories, org size 57 engineer-days: S16.1 to S16.13 as this plan sized them, 48 against the earlier org figure of 37, plus S16.14 to S16.18 at 3, 2, 2, 1 and 1; this plan 60, because Story 16.14 is 4 days, Story 16.15 is 3, Story 16.5 is 6.5 and Story 16.18 is 1.5). The goal is the issue's: thin chart, Rollouts,
no SQS, platform YAML out, origin TLS with
certificate reload and a client address from a header that only the edge can send behind Cloudflare (PROXY protocol v2 kept as a client switch), git-driven route registration and bootstrap, capacity measured, ADR 0028 amended.

### Story 16.1: Remove SQS and `AWS_REGION`, add the single-broker Kafka gate level

Org story S16.1; 4 days (org 2, +2 for the gate level); GW-FR-1, GW-FR-2, GW-FR-3. Also covers GW-NFR-3 (applies to every story that changes Rust code) and GW-NFR-6 (no AWS default). Direct removal (assumption in `research.md`); the gate level is added here because the one-broker test platform could not otherwise run the gateway (prod runs three brokers, replication factor 3
and min ISR 2, and keeps `enforce`, org strategy 10.6).

**Tasks:**

- Delete `crates/shared/infrastructure/src/messaging.rs` with its tests and export, `crates/internal/health-check/infrastructure/src/probe/sqs.rs` with its tests and integration test, the workspace dependencies `aws-config`, `aws-sdk-sqs` and the dev dependency `aws-smithy-mocks`; refresh `Cargo.lock`.
- In `crates/service`: remove the `AWS_*` and `SQS_*` arguments from `cli.rs`, `Config.sqs` and its collector lines and cross-field rules from `config.rs`, `SqsProbe` from `bootstrap.rs` `probes()`; update every test that names SQS (listed in `research.md` 2.2).
- Remove the variables from `.env`, the compose files (LocalStack stays only for `aws-load-tests`; `ensure-deps` stops starting it), the deploy manifests (until Story 16.3 deletes them), `docs/environment.md` (rows and the cross-field sentence), `docs/operations.md`, `README.md`; remove `messageBroker` and its relationships from `workspace.dsl`.
- Maintainer request PC-1: remove the AWS crates from the allow-lists of `architecture.toml` and ban the AWS SDK family (`aws-config`, `aws-sdk-*`, `aws-smithy-*`, `aws-runtime`, `aws-sigv4`, `aws-types`, `aws-credential-types`) in `deny.toml`, keeping `aws-lc-rs` and `aws-lc-sys` (the rustls provider) allowed; the story proves the negative with a throwaway dependency recorded in its evidence.
- Add `ConfigGates::SingleBroker` (domain), parse `single-broker` in `config.rs`, accept it with `APP_ENV=prod`, keep `relaxed` for `dev` and `test` only; only `values-test.yaml` selects `single-broker` and `values-prod.yaml` keeps `enforce` (Story 16.4 tests both); the gate accepts replication factor 1 with min ISR 1 and keeps every other rule and the ACL checks; unit tests
  for each rule; documented in `docs/environment.md`. Draft ADR 0035 as proposed.

**Acceptance Criteria:**

- **Given** an environment with no `AWS_*` and no `SQS_*` variable, **When** `service check-config` and `service serve` run, **Then** the check exits 0, the service becomes ready and `GET /api/health` answers 204.
- **Given** the dependency tree of the `service` binary after PC-1, **When** the architecture gate and the dependency policy run with an AWS SDK crate added, **Then** both fail, and **When** they run on the unchanged TLS stack, **Then** `aws-lc-rs` passes.
- **Given** `KAFKA_CONFIG_GATES=single-broker` and a state topic with replication factor 1, min ISR 1 and every other setting of the state topic, **When** the startup gate runs with `APP_ENV=prod`, **Then** it passes.
- **Given** the same level and a topic with `unclean.leader.election.enable=true` or a missing ACL, **When** the gate runs, **Then** it fails; **Given** the variable unset, **Then** `enforce` applies.
- **Given** the three-broker prod platform, a state topic with replication factor 3 and min ISR 2 and `enforce`, **When** the startup gate runs with `APP_ENV=prod`, **Then** it passes; **Given** replication factor 1 at `enforce`, **Then** it fails.

**Gates:** `make.format`, `make.lint_code`, `make.unit_tests`, `make.architecture`, `make.complexity`, `make.tests_with_coverage`, `make.e2e_tests`, `make.mutation_tests_diff`, `make.validate_architecture_model`, `make.docs_check`.

**Org dependencies:** none (template removal tracked by org E12).

**Depends on:** none

### Story 16.2: Adopt the publish, CI and promote workflows

Org story S16.2; 2 days; GW-FR-5, GW-FR-28, GW-FR-35 (pin rule). Also covers GW-NFR-5, layer 1 of the delivery test gate (decision P-D6, org S36.1) and the image side of success criterion SC-9 (the chart and promotion side is Story 16.3; the promotion machinery is org E8). Replaces the hand-pushed `0.1.0` tag.

**Tasks:**

- Add `ci.yml`, `publish.yml` and `promote.yml` as thin callers of the reusable workflows of bootstrap-infrastructure at a pinned commit; keep `release.yml` and make `publish.yml` ignore `deploy/chart/release.yaml` and the release commit; prove on a branch that one merge publishes once.
- First task: build the prod image on arm64 (native runner) and fix what fails; confirm that `docker buildx` produces both platforms and that `make.image_scan` passes on both.
- Remove the tag `0.1.0` from every manifest (replaced by `release.yaml` in 16.3); record the image name `ghcr.io/vilnacrm-org/api-gateway-service`.
- Maintainer request PC-7 only if zizmor rejects a thin workflow.
- **T16.2.5** Publish precondition, layer 1 of the delivery test gate (GW-FR-28, org S36.1): `ci.yml` and `publish.yml` declare `quality_target: ci`; the reusable publish workflow runs `make ci` (every stage of `CI_GATES` in the `Makefile`: preflight, static analysis, tests with coverage and end-to-end, contracts, mutation of the diff, delivery, CLI) on the exact commit before
  the release image is pushed or signed, and links the result in the release pull request. `make ci` builds its own test image for the image-dependent checks (`build-prod-image`, the image scan, Schemathesis on the production image and the smoke load test), and that image is never pushed or signed. On a push to `main` the mutation stage diffs against `HEAD~1`, as `tests.yml`
  does today. Prove it on a throwaway branch with a seeded `clippy` finding: no release image is pushed, no signature, `deploy/ci` red. On a pull request the jobs of `tests.yml`, `quality.yml`, `contracts.yml` and `load-tests.yml` keep running in parallel; `make ci` is the binding full lane for publishing, and the lane table of `implementation-readiness.md` names it for every
  subset.
- **T16.2.6** One pin rule (GW-FR-35, parity row GW-P-41, org S36.31): the three callers reference the reusable workflows by full commit SHA with the version in a comment (the `github-actions` ecosystem of `.github/dependabot.yml` keeps them current), and `make validate-invariants` fails a reference that is a branch or a tag. `scripts/check-invariants.sh` is protected, so the check is a request under PC-6; the rule text is owned by org S36.31 and replaces the `refs/heads/main` references of the template bundles.
- The chart push, the release pull request, the digest references in the chart and the promotion run need `deploy/chart/`; they are tasks and criteria of Story 16.3, which runs the workflows of this story against the new chart. The reusable publish workflow must succeed without `deploy/chart/` until Story 16.3 adds it.

**Acceptance Criteria:**

- **Given** a push to `main` whose `make ci` is green, **When** `publish.yml` runs, **Then** the image is published once and its digest verifies with both signatures (the chart push and the release pull request are proved in Story 16.3, which creates the chart).
- **Given** a commit on `main` whose `make ci` fails (the seeded `clippy` finding), **When** `publish.yml` runs, **Then** no release image is pushed or signed, `deploy/ci` is red and the release pull request does not open.
- **Given** a caller that references a reusable workflow by a branch or a tag, **When** `make validate-invariants` runs after PC-6, **Then** it fails, and **Given** a full commit SHA, **Then** it passes.
- **Given** a hand-pushed tag, **When** the admission fixture of the org plan runs, **Then** the tag is rejected.
- **Given** the cocogitto release commit on `main`, **When** it lands, **Then** no second publish starts.
- **Given** a published image, **When** its manifest is inspected, **Then** it lists `linux/amd64` and `linux/arm64`.

**Gates:** `make.image_scan`, `lint-repo` (actions lint), `make.validate_invariants`, the workflow runs themselves.

**Org dependencies:** S6.3 (release pull request), S6.1 and S6.2 (publish and signing), S36.1 (publish precondition), S36.31 (pin rule).

**Depends on:** none

### Story 16.3: Thin chart and the ADR 0028 invariants as tests

Org story S16.3; 3 days; GW-FR-6, GW-FR-7, GW-FR-35. Also covers the chart and release side of GW-FR-5 and success criterion SC-9, GW-FR-27, GW-NFR-4 and GW-NFR-6. The 28 retired Bats invariants become helm-unittest suites (mapping in `architecture.md`). The ephemeral install of the org (org S36.32) is Task T16.3.8: the target installs the chart, and the assertion that the two
hook Jobs run belongs to Task T16.8.3 of Story 16.8, because those Jobs exist only from there.

**Tasks:**

- Create `deploy/chart/` (`Chart.yaml`, `Chart.lock`, `values.yaml`, `values.schema.json`, `values-local|test|prod.yaml`, `release.yaml`, `templates/`, `tests/`) rendering `iam-gateway` and `iam-control` Rollouts, the Services (public 443 to 8443, decision 9091, internal 9090, peers headless, control 80 to 8081), `iam-fleet` ConfigMap, PDBs, read-only RBAC, ServiceAccounts, and the single-AZ values.
- Overrides the library does not cover (probe path and port, exec preStop, several Service ports, metrics port) are local templates; each is raised as a finding to org S7.2 or S7.3.
- Add the chart targets (`chart-lint`, `chart-test`, `chart-render`) to `make/service.mk`; document them in `docs/make-targets-service.md`.
- Wire the chart into the workflows of Story 16.2: `publish.yml` pushes the chart with the image digest and opens the release pull request that changes only `deploy/chart/release.yaml`; `promote.yml` runs against it (abort, rollback and `hold-prod` paths of org S8.8, evidence filed to org E8).
- Draft ADR 0033 as proposed. Delete `deploy/kubernetes/` once the parity map is complete (the route sample moves to `tests/fixtures/routes/user-service.json` for `features/iam_route_configurations.feature`).
- Maintainer requests PC-2 (tool pins), PC-3 (yamllint and prettier ignore for templates), PC-4 (gates) and PC-5 (delete `deploy-manifests.bats`).
- **T16.3.7** Pull-request review aids (GW-FR-35, parity row GW-P-39, org S36.28 and S36.27): `ci.yml` calls the rendered-diff job of org S36.28 for every pull request that changes `deploy/chart/**`. The new target `chart-diff` of `make/service.mk` renders the chart for `values-test.yaml` and `values-prod.yaml` from the working tree and from the chart version pinned in `deploy/chart/release.yaml` and prints the delta, so a reviewer sees the manifest effect of a template or values change and not only the digest line of a release pull request. The check fails when the delta deletes a PersistentVolumeClaim, Secret, Certificate or CustomResourceDefinition and the pull request lacks the label `approved-config-change`. The chart owns no PersistentVolumeClaim, StatefulSet or database cluster, so the prune-safety annotations of org S36.27 have nothing to carry here; a chart test asserts that none of those kinds is rendered.
- **T16.3.8** Ephemeral install (org S36.32): the new target `chart-k3d-test` of `make/service.mk` is the target that the per-pull-request k3d install of the org calls. It creates a throwaway k3d cluster, installs the chart with `values-local.yaml` and removes the cluster. A bare k3d has no PostgreSQL, Kafka or Valkey and Story 16.8 has not yet created the `migrate` hook, so
  the assertion here is limited: the API server and the policies admit every rendered resource and the pods are scheduled. A chart that fails that fails the pull request; the
  target is documented in `docs/make-targets-service.md`. Task T16.8.3 adds the dependencies and the readiness assertion once Story 16.8 has created the hook Jobs.

**Acceptance Criteria:**

- **Given** the prod values, **When** the chart is rendered, **Then** 2 replicas, host spread with `ScheduleAnyway` and no `minDomains`, `READINESS_AZ_FLOOR=1`, no node-pool selector or toleration, a CPU request without a CPU limit, memory request equal to the limit and a grace period of at least 120 s are present.
- **Given** a values file with `minDomains: 3`, a CPU limit, a `subPath` on the TLS mount or a pooler database host, **When** the chart tests run, **Then** they fail.
- **Given** the test values, **When** rendered, **Then** the Rollout has 1 replica and the same invariants hold.
- **Given** any values file, **When** rendered, **Then** every pod runs non-root with a read-only root filesystem, all capabilities dropped and `RuntimeDefault` seccomp, no Secret value is rendered, and the default `values.yaml` holds no AWS-specific value.
- **Given** a push to `main` with the chart, **When** `publish.yml` runs, **Then** the chart is pushed signed and pinned by digest, a release pull request changes only `deploy/chart/release.yaml`, and every image reference in the chart is a digest.
- **Given** a merged release pull request, **When** `promote.yml` runs, **Then** the release reaches test and then prod (the `deploy/prod` ref) only through git refs, and the abort, rollback and `hold-prod` paths are exercised on the gateway as pilot.
- **Given** a pull request whose chart is rejected by the API server or the policies, or whose pods cannot be scheduled, **When** `chart-k3d-test` runs, **Then** the install fails and the pull request check is red; the target does not wait for readiness.
- **Given** a pull request that changes `deploy/chart/templates/**` or a values file, **When** `ci.yml` runs, **Then** one comment shows the rendered delta for the test and prod values against the released chart; **Given** a delta that deletes a PersistentVolumeClaim, Secret, Certificate or CustomResourceDefinition and no label `approved-config-change`, **Then** the check fails; **Given** no manifest change, **Then** it reports no delta and passes.

**Gates:** the chart test and lint targets, `make.docs_check`, `make.validate_invariants`.

**Org dependencies:** S7.11 (library chart published), S7.2, S8.8 (abort, rollback and `hold-prod` paths), S36.28 (rendered diff), S36.32 (ephemeral install).

**Depends on:** 16.1, 16.2

### Story 16.4: Platform YAML moved out, mesh listener dropped, access-decision store on VictoriaLogs

Org story S16.4; 6 days (org 3, +3 for the access-decision store); GW-FR-4, GW-FR-8, GW-FR-9. The repository keeps only its own deployment.

**Tasks:**

- Remove `deploy/platform/{strimzi,valkey,loki,alloy}`;
  express the topics, users, ACLs, transactional id and group of the retired Strimzi files as chart values (`kafka.topics|users|acls`) checked per environment against `tests/fixtures/kafka-principals.json` filtered by `environments`, with the replication settings per environment (`values-prod.yaml`: replication factor 3, min ISR 2, `KAFKA_CONFIG_GATES=enforce` on the
  three-broker prod Kafka; `values-test.yaml`: replication factor 1, min ISR 1, `single-broker`); hand the `notification-service` principal and topic to its owner in a note (no change to its pull requests); the byte-rate quota of `iam-gateway-bootstrap` becomes a `kafka.users` value of the provision Job of org S7.6, which now carries per-user quotas, so it is kept; rewrite the
  "Platform resources" section of `docs/operations.md` and amend ADRs 0029 and 0019 ("amended by"); PC-5 for `deploy-platform.bats`.
- Remove the mesh listener: `GATEWAY_MESH_LISTEN`, port 8444, `Sockets.mesh`, `ProxyRouters.mesh`, the five-address rule (four), the Service and policy entries; keep the `ROLE_SERVICE` caller rule for the management API only; update `docs/environment.md`, `docs/operations.md`, `workspace.dsl`.
- Rename the namespace to `api-gateway` (`IAM_NAMESPACE`, `DEFAULT_GATEWAY_NAMESPACE`, static pod names, RBAC) with tests; the test environment of the same cluster is `api-gateway-test` (org strategy 3.5) and takes its namespace from the same value, so no name is written into a template.
- NetworkPolicy: default deny; ingress 8443 from the `edge` namespace (the platform admits the edge itself only from the `cloudflared` namespace, org S4.4, so the path is cloudflared, edge, gateway), 9092 and 8081 from `observability`, 9090 of the gateway from `iam-control` and the gateway pods, 8081 of `iam-control` from the gateway pods, 9091 of the gateway from the
  decision-caller namespaces only (`vilnacrm.io/iam-role: decision-caller`, kept from the current policy), 8081 of `iam-control` from the route-register Job pods of the service namespaces (pod and namespace selector, org section 3.5); egress to Kafka 9093, Valkey, `pg-rw` 5432 (the control plane and the `migrate` and `iam-bootstrap` hook Job pods only, selected by the Job pod
  labels), the Kubernetes API (the gateway for endpoint discovery and `iam-control` for TokenReview, each its own rule), DNS, VictoriaLogs and the upstream namespaces; helm-unittest for shape and a k3d denial test for behaviour.
- Access-decision store: a one-day spike against the pinned VictoriaLogs (push compatibility, acknowledgement, LogsQL query, readiness endpoint); then `VictoriaLogsAccessLogQuery` behind `AccessLogQuery`, `ACCESS_LOG_STORE`, the readiness probe, integration tests with a VictoriaLogs container; write ADR 0036 (the hot store on VictoriaLogs at 3 days prod and 2 days test; the older decisions in the locked archive of Story 16.15, decision D-2), cap `ACCESS_LOG_QUERY_MAX_RANGE` in the chart values at the hot retention (`72h` prod, `48h` test), and make the adapter answer a malformed, tampered or foreign `after` cursor with 400 and a problem document (decision Q-6). First record what the Loki adapter answers today (`features/iam_logs.feature` and the OpenAPI snapshot are the places to read): if it is already 400, the criterion below is a regression test and the snapshots stay; if not, this story makes the contract change and regenerates the snapshots.

**Acceptance Criteria:**

- **Given** the repository, **When** searched for Strimzi, Valkey, Loki, Alloy and mesh manifests and `GATEWAY_MESH_LISTEN`, **Then** nothing is found.
- **Given** the NetworkPolicy and a test pod outside the allowed sources, **When** it connects to 8443, 9090, 9091, 9092 and 8081, **Then** every connection is denied; **Given** an unlisted egress, **Then** it is denied; **Given** a route-register Job pod of a service namespace, **When** it calls 8081 of `iam-control`, **Then** the connection is admitted; **Given** a pod of a decision-caller namespace, **When** it calls 9091 of the gateway, **Then** the connection is admitted and a pod of any other namespace, `iam-control` included (the control plane does not call 9091), is denied; **Given** the NetworkPolicy already installed (the upgrade case), **When** the `migrate` and `iam-bootstrap` hook Jobs run, **Then** they reach PostgreSQL on 5432, and a gateway pod and any other pod except `iam-control` still cannot.
- **Given** the chart values, **When** the topic and ACL checks run, **Then** `values-prod.yaml` equals the retired Strimzi settings (replication factor 3, min ISR 2, `enforce`), `values-test.yaml` is the only file with replication factor 1 and `single-broker`, and a prod values file with either of them fails the chart tests;
  **Given** the principal fixture filtered to `prod`, **Then** the principals of `values-prod.yaml` equal that set and `kafka-state-check` is absent; **Given** the fixture filtered to `test`, **Then** the principals of `values-test.yaml` equal that set (the four retired principals while Story 16.18 has not yet added its own), and a missing or extra principal fails in either environment;
  the expectation for `kafka-state-check` belongs to Story 16.18.
- **Given** a VictoriaLogs store, **When** the audit lane is pushed and `GET /api/access-decisions` is read, **Then** the records are returned with the same fields and cursor, and `/api/health` reports the store ready; **Given** the store down, **Then** audit-or-deny refuses audited operations as before.
- **Given** an `after` cursor that the service did not seal (malformed, truncated, or sealed under another `ACCESS_LOG_CURSOR_KEY`), **When** `GET /api/access-decisions` is called, **Then** the answer is 400 with a problem document that does not echo the cursor, and no query reaches the store.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, `make.architecture`, `make.validate_contract_snapshots`, the chart and k3d targets.

**Org dependencies:** S27.4 (ACL and prefix tests), S7.3, S7.6, S5.1, S9.3 (VictoriaLogs and Vector).

**Depends on:** 5.6, 16.3

### Story 16.5: Trusted client address behind the edge, PROXY protocol v2 as a client switch

Org story S16.5; 6.5 days (org 5, +1.5, the half day being the header variant of the Story 26.1 fixture); GW-FR-10, GW-FR-24 (answers). Also covers GW-NFR-4 (address spoofing negative test) and GW-NFR-9. On the hosting of 2026-12-12 users reach the gateway through Cloudflare, the tunnel (cloudflared), the edge and the gateway's ClusterIP Service. Cloudflare ends the
users' TLS and sends the client address in `CF-Connecting-IP`; the edge always
overwrites one client-address header from it (or strips the header when `CF-Connecting-IP` is absent); the gateway trusts that header only on a connection from the edge's side of the cluster, because the NetworkPolicies admit the edge only from the `cloudflared` namespace and the gateway only from the `edge` namespace. The PROXY v2 acceptance that exists in the code stays as a
client switch for installs without Cloudflare. Today the gateway trusts no forwarded header: the pipeline drops every client-supplied address header, `cf-connecting-ip` included, and writes `X-Forwarded-For` from the address it decided itself (`pipeline/headers.rs`), so the header path is new code.

**Tasks:**

- Header path: the new setting `GATEWAY_CLIENT_ADDRESS_HEADER` (a header name; unset means the connection address, or the PROXY v2 address when that switch is on). When it is set, the client address of a request is the single valid IPv4 or IPv6 address in that header, but only when the peer address lies inside `GATEWAY_PROXY_TRUSTED_CIDRS`; a header from any other peer, an
  empty value, a list, a port suffix or an unparsable value is ignored, the peer address is used and `proxy_header_refused_total` counts it (one metric for both paths). The address reaches `X-Forwarded-For` at the upstream (still written by the pipeline from the decided address), the access record and `rate_key`; settle which access-record field carries the address and add it
  when missing, checking the contract impact on `GET /api/access-decisions`.
- Connection limits behind a pooled edge: for a peer inside `GATEWAY_PROXY_TRUSTED_CIDRS` (the edge) the gateway does not apply the per-address accept cap (`connections_per_ip`, 64, taken when a connection is accepted and before any header is read), the per-subject connection cap (`connections_per_subject`, 32, `pipeline/connection_limit.rs`) or the early retirement of a
  connection at 2000 requests per second or 100000 requests (`early_rate` and `early_requests` of `edge.rs`). One pooled edge connection carries many clients, so each of the three rules would count or retire all of them together. The story instead sizes the limits of the pool itself (the connections one edge pod may hold to one gateway pod, with a ceiling that fits the
  descriptor budget of the gateway and `max_concurrent_streams`; the values are measured in Story 16.10) and moves the per-client enforcement to the request layer: the request rate of ADR 0027 and a new in-flight request count, both keyed on the trusted header address, and an in-flight count keyed on the subject in place of the connection cap of 32. A peer outside the trusted
  list keeps the three connection rules unchanged. ADR 0033 records the choice.
- Strip the header: the gateway removes the header named by `GATEWAY_CLIENT_ADDRESS_HEADER` from every request before it proxies upstream, whatever its name (also a name that is not in `CLIENT_ADDRESS_HEADERS`), and ignores it when the peer is outside the trusted list. A test with a custom name such as `X-Edge-Client-Ip` shows, for a trusted and an untrusted peer, that the
  upstream receives no such header and that `X-Forwarded-For` is the only address header, written by the pipeline.
- Add `GATEWAY_PROXY_TRUSTED_CIDRS` (parsed with `std::net`, required non-empty when `GATEWAY_CLIENT_ADDRESS_HEADER` is set or `GATEWAY_PROXY_PROTOCOL=true`, with `APP_ENV=prod`), refusal logged and counted, configuration tests, `docs/environment.md` for both settings.
- Confirm by tests the header variants (IPv4, IPv6, a repeated header, a mixed-case name, a value with a port, a list, an empty value, a header from a peer outside the list, an absent header from a trusted peer) and the PROXY v2 variants of the client switch (IPv4, IPv6, `LOCAL`, TLVs, truncated, oversized, slow header, a TLS ClientHello without a header).
- Add the header variant to the fixture of Story 26.1 (`tests/k3d/edge-spike/backend.yaml`): the same gateway pod and stub upstream with `GATEWAY_CLIENT_ADDRESS_HEADER` and a trusted list set, beside the PROXY v2 variant that Story 26.1 builds; record in `docs/operations.md` which edge behaviours it tells apart (client-address header overwritten from `CF-Connecting-IP`, forged
  header replaced, header stripped when `CF-Connecting-IP` is absent). Send the result to the owner of org S26.1 as an update.
- Run the edge integration test of org S26.1 with the chosen edge in k3d and a stand-in for cloudflared: a request with `CF-Connecting-IP` reaches the gateway with the overwritten header, a forged header is replaced, an absent `CF-Connecting-IP` strips it, and the edge's health check comes from EndpointSlice readiness, not from a TCP probe of 8443.
- Chart: `gateway.clientAddressHeader` and the trusted list in the values; the list is the cluster pod CIDR (`--cluster-cidr`, one value per cluster, k3s default `10.42.0.0/16`, the rehearsal cluster has its own) that the platform publishes, because edge pods have no CIDR of their own. The list is a coarse second check and the ingress rules of Story 16.4 are the boundary, which
  is why this story waits for the chart (16.3) and that policy (16.4).
- Who is trusted: port 8443 also admits the verify pods (test) and the smoke pods (prod), and both lie inside the pod CIDR, so the list cannot tell them from the edge. The exception is written down and tested: only the edge pods, the verify pods in test and the smoke pods in prod can reach 8443 (a k3d test lists the admitted sources and no other pod connects); the verify and
  smoke helpers never set the client-address header, and a chart test asserts that the prod render admits no pod to 8443 other than the edge and the smoke pods. The plan relies on the embedded network-policy controller of k3s being enabled (the platform's `--disable-network-policy` is unset, a preflight of org S3.1 asserts it, and the k3d denial tests of Story 16.4 run on k3s).
  Traffic from a node or a pod with `hostNetwork` leaves from the `cni0` address of its node, which is inside the pod CIDR, and the policy controller does not filter it; that source can send a forged header to a pod on its own node only with root on that node, which also gives it the pod's secrets, so it is recorded as a residual in ADR 0033 and not excluded in code.
- Send the facts this story adds (the header contract, the trusted sources, the refusal metric, the pooled-connection decision) to the owner of the org edge ADR (S26.5) as an update; it is not a prerequisite of that ADR.

**Acceptance Criteria:**

- **Given** a request from a trusted peer that carries the client-address header with a client address, **When** it arrives, **Then** the upstream receives that address in `X-Forwarded-For`, the access record carries it and the per-address limit counts it.
- **Given** the header from a peer outside the trusted list, **When** it arrives, **Then** it is ignored, the peer address is used and the refusal is counted.
- **Given** the header variant of the fixture behind a candidate edge that receives `CF-Connecting-IP` from a cloudflared stand-in and overwrites the client-address header, **When** a client connects, **Then** the echoed address is the client's, and **Given** a forged header from the client, **Then** the echoed address is still the client's.
- **Given** a connection from outside the trusted list in the header variant, **When** it carries the header, **Then** the echoed address is the peer's and the harness reports the refusal.
- **Given** a request from a trusted peer without the header, or with an empty, malformed or list value, **When** it arrives, **Then** the peer address is used and the request is served.
- **Given** two clients behind one edge pod (the same trusted peer, two header addresses), **When** one of them exceeds its request rate or its in-flight limit, **Then** that client receives 429 and the other client is served in the same interval.
- **Given** a trusted peer that holds more than 64 connections, or a subject whose requests use more than 32 edge connections, or a connection past 2000 requests per second or 100000 requests, **When** the next request arrives, **Then** nothing is refused or retired for those reasons; **Given** a peer outside the trusted list, **Then** the three connection rules apply as before.
- **Given** a request from a trusted or an untrusted peer, **When** it is proxied, **Then** the upstream receives no header with the configured name and `X-Forwarded-For` is the address that the pipeline decided.
- **Given** `GATEWAY_PROXY_PROTOCOL=true` (the client switch) and a PROXY v2 header from a trusted peer, **When** a request arrives, **Then** the upstream receives the header's address; **Given** a connection without the header, **Then** it is closed and counted; **Given** a header from a peer outside the list, **Then** it is refused and the address is not trusted.
- **Given** the metrics catalogue test, **When** it runs, **Then** the only additions are `proxy_header_refused_total` (this story) and `tls_reload_failures_total` (Story 16.6), and no label carries an address, a subject id or a path.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, `make.validate_contract_snapshots`, `make.validate_configuration`.

**Org dependencies:** S26.5 (edge ADR), S26.1 (edge matrix), S3.1 (edge install).

**Depends on:** 16.1, 16.3, 16.4, 26.1

### Story 16.6: Certificate mount and reload on renewal

Org story S16.6; 4 days (org 3, +1); GW-FR-11. The reload exists (`ReloadableCertificate`, `watch_files`); the story makes it deployable and observable. Users' TLS ends at Cloudflare, so this certificate is the origin certificate that the edge validates when it connects to the gateway over HTTPS; `api.<domain>` is a first-level host of its zone, which Cloudflare's Universal certificate covers.

**Tasks:**

- Chart: Certificate (`api.<domain>`, issuer from values: the DNS-01 issuer of the platform with the Cloudflare solver, a self-signed issuer in the local values), Secret `iam-gateway-tls` mounted at `/etc/service/tls` with no `subPath` (schema and test), `tls.*` values; rotation policy `Always`.
- Metric events for a rejected or unreadable pair (`tls_reload_failures_total`) and an alert; catalogue and `docs/operations.md` updated.
- Tests: unit tests of `check` and `apply` already cover a bad pair; add a test for a pair written non-atomically and one swapped between key and certificate; k3d test with a 1 h Certificate renewed after 5 minutes (cert-manager minimums) shows a new serial on new connections with the pod's start time unchanged.

**Acceptance Criteria:**

- **Given** a renewed certificate, **When** the mounted files change, **Then** new connections receive the new serial with no restart.
- **Given** a malformed or mismatched pair, **When** it is mounted, **Then** the old certificate stays active, one error is logged and `tls_reload_failures_total` increases.
- **Given** a values file that mounts the Secret with `subPath`, **When** the chart tests run, **Then** they fail.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, the chart and k3d targets.

**Org dependencies:** S3.2 (origin certificates by DNS-01).

**Depends on:** 16.3

### Story 16.7: ServiceAccount-token route registration

Org story S16.7; 6 days (org 5, +1); GW-FR-13, GW-FR-14. Also covers GW-NFR-4 (foreign ServiceAccount token negative tests). ADR 0034.

**Tasks:**

- Write ADR 0034 first (TokenReview chosen, offline JWKS and shared credentials rejected) and have the security lens review it.
- `KubernetesTokenReviewVerifier` over the existing Kubernetes client; composite verifier that routes by an unverified `iss` peek only; allow-list `SERVICE_ACCOUNT_ALLOWLIST` and audience `SERVICE_ACCOUNT_AUDIENCE`; memo at most 30 s; principal mapping to `ROLE_SERVICE`; 401 and 403 problems that never echo the token.
- `service iam-bootstrap --principal <name>=<system:serviceaccount:ns:name>` (repeatable, idempotent) seeds the principal with the system role `route-registrar` by default;
  the repeatable `--role <name>=<role>` selects another role from the closed set `route-registrar` and `policy-drill`, and `policy-drill` holds only the permission to start a policy resync (`POST /api/policy-resyncs`), to read bulk operations and to read the policy status (`GET /api/policy-status`, operation `api_policy_status_get`).
  The bulk-operation read is the rule-table action `bulk_operation.read`, whose catalogue key is `rest:iam:GET /api/bulk-operations/{id}` (`docs/operations.md`), and it is catalogue-wide: the handlers do not compare the requester, and the drill principal, an internal service account, holds the same read as operators; a requester-scoped read is out of scope;
  documented route-file contract and the example for the route Job.
- Chart: ClusterRole with `create` on `tokenreviews` only, binding, egress rule to the API server; the SealedSecret fallback documented and off.
- Tests: stub API server for TokenReview in integration tests; negative cases (wrong audience, unlisted account, expired, unbound token, API server down is 503 and never allows);
  a bootstrap test that seeds one principal per role and asserts the exact permission set of each (`policy-drill` can start a resync and read the policy status, and cannot register a route, write an upstream or manage a role, and `route-registrar` cannot start a resync), and that an unknown role exits 1; the `route-register` contract: repeated apply is a no-op that creates no policy version;
  Gherkin scenario; k3d test with a real projected token.
- Independent review of the security-sensitive code before commit.

**Acceptance Criteria:**

- **Given** an allowed ServiceAccount with a projected token, **When** the route Job applies a route set, **Then** the routes apply and a repeat is a no-op without a new policy version.
- **Given** a ServiceAccount not on the allow-list, a wrong audience or an expired token, **When** it calls the management API, **Then** the answer is 403 or 401 and no policy change occurs.
- **Given** TokenReview unreachable, **When** a call arrives, **Then** it is refused with 503, never allowed.
- **Given** the rendered chart, **When** the RBAC tests run, **Then** the only cluster-scoped right is `create` on `tokenreviews.authentication.k8s.io` for the `iam-control` ServiceAccount, and egress to the Kubernetes API is its own NetworkPolicy rule.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, `make.architecture`, `make.validate_contract_snapshots`.

**Org dependencies:** S7.7 (route-register Job), S16.1.

**Depends on:** 16.3

### Story 16.8: `iam-bootstrap` hook, PreSync migrate and the direct database connection

Org story S16.8; 4 days (org 3, +1); GW-FR-15, GW-FR-16. Also covers GW-NFR-8. Covers G-C.

**Tasks:**

- **T16.8.1** `service iam-bootstrap`: a repeat run with the same arguments exits 0 and prints `already bootstrapped`; a different admin on an existing administrator stays an error (exit 1); features and tests updated.
- **T16.8.2** Chart hooks: `migrate` (PreSync) then `iam-bootstrap` (sync wave after it) with `bootstrap.adminUserId`, `bootstrap.iamHost` and the declared principals from values; both Jobs and the control plane take `DATABASE_URL` from the CloudNativePG read-write service (`pg-rw`, decision C4 of the org plan) and the values schema accepts no other host for them; the Job
  completes with `iam-control` not yet running (writes use `published` mode and wait for no pod).
- **T16.8.3** Readiness and hook assertion in the ephemeral install (org S36.32): `chart-k3d-test` (Task T16.3.8) now installs the dependencies that the Rollouts need in the k3d values (a one-instance PostgreSQL, a one-broker Kafka with `single-broker`, a standalone Valkey), then waits for the `migrate` and `iam-bootstrap` hook Jobs to complete and for the Rollouts to become
  ready, and fails when any does not, so a broken hook Job or a Rollout that cannot start fails the pull request. The install target belongs to Story 16.3 and the assertion to this story, because the hooks exist only from here.
- **T16.8.4** Failover: `pg` has three instances and a synchronous standby (org strategy 10.6), so a primary failover drops the session. A test with a closed connection shows that the relay gives up leadership at the next batch opening, the pool reconnects through `pg-rw` and leadership is taken again once the guard passes on the new primary, with no outbox row lost or published twice.
- **T16.8.5** `scripts/ci/check-additive-migrations.sh`: rejects a new `*.up.sql` that drops, renames, truncates or retypes unless it carries `-- additive-ok: <reason>`; run by the chart lint target and by the migration review; bats coverage and `make ci` wiring are PC-4 and PC-5.
- **T16.8.6** Session-mode guard: the relay leadership refuses leadership with a clear error unless session affinity is established for the whole lease, and two equal `pg_backend_pid()` values do not establish it (a transaction-mode pooler with one idle backend returns the same pid twice, and a pooler behind another host name passes the schema check); the probe sets a
  session-level marker and holds the advisory lock on the lease connection, checks the pid, the marker and the lock (visible in `pg_locks` under that pid) across separate statements and a transaction boundary, repeats the check at the opening of every relay batch (the existing per-batch lease check of `lease_leadership.rs` `open_batch`, which runs inside the batch transaction
  before any write and rolls the batch back, with no leader write, when it fails), checks that `pg_stat_activity.client_addr` for `pg_backend_pid()` equals the pod's own IP (downward API `status.podIP`, passed as `POD_IP` in the chart env, always set by the chart and required by `values.schema.json`), which a pooler cannot satisfy because the server then sees the pooler's
  address, and that `pg_stat_activity.client_port` for that pid is the local port of one of this process's own sockets to the database address (sqlx 0.9.0 does not expose the local port of a connection, so the guard reads `/proc/self/net/tcp` and `/proc/self/net/tcp6` and matches the socket inodes under `/proc/self/fd`), which confirms that the server-side client is a socket of
  this process, and a same-pod pooler's socket is not; where `/proc` is unavailable the port check is skipped with a warning only with `APP_ENV` `dev` or `test`, and `prod` refuses leadership; when `POD_IP` is unset and `APP_ENV=prod` the guard refuses leadership and logs the reason; only with `APP_ENV` `dev` or `test` (local Compose and CI) is the address check skipped, with a
  warning log, while the port, pid, marker and lock checks still apply; the integration test of this story sets `POD_IP` to the container address to exercise the check; `POD_IP` is documented in `docs/environment.md`; the guard gives up the lease at the next batch opening when any of them changes; the accepted window is a batch that is already running when the session changes
  (it ends under the check made at its opening) plus the wait for the next batch, and the relay has no separate renewal timer; chart schema rejects a database host that names a pooler and any extra container in the `iam-control` pod (no `extraContainers` or sidecar value; the chart renders only the container `control`), and a helm-unittest test asserts that the rendered
  `iam-control` Rollout pod has exactly that container list; `DATABASE_LISTEN_URL` points at the same instance; the session test of Story 25.3 (delivered earlier, in P0) is extended with the guard's message.

**Acceptance Criteria:**

- **Given** a fresh database, **When** the hooks run, **Then** the admin and the declared principals exist, and **When** they run again, **Then** nothing changes and the exit is 0.
- **Given** a pull request adding a migration that drops a column, **When** the additive check runs, **Then** it fails; **Given** the marker with a reason, **Then** it passes with a note.
- **Given** a pull request whose `migrate` or `iam-bootstrap` hook Job is broken, **When** the ephemeral k3d install of T16.8.3 runs, **Then** the install fails and the pull request check is red.
- **Given** a failover of the `pg` primary, **When** the session drops, **Then** the relay gives up leadership, reconnects through `pg-rw` and takes leadership again after the guard passes on the new primary, and no outbox row is lost or published twice.
- **Given** a values file that points the `migrate` or `iam-bootstrap` hook Job at `pg-r`, `pg-ro`, a pooler or any host other than the `-rw` service, **When** the chart tests run, **Then** the schema rejects it.
- **Given** a single-backend transaction-mode pooler between the pod and PostgreSQL, **When** the relay tries to take leadership, **Then** it refuses because the client address the server sees is the pooler's, and logs the reason; **Given** a pooler sidecar added to the `iam-control` pod through values or a template, **When** the chart is rendered or the relay tries to take leadership, **Then** the schema or the container-list test fails, or the guard refuses because the client port is not a socket of this process; **Given** a backend change or a client address that differs from the pod IP after leadership was taken, **When** the next relay batch opens, **Then** the batch does no write and leadership is given up; **Given** `APP_ENV=prod` and `POD_IP` unset, **When** the relay tries to take leadership, **Then** it refuses and logs the reason.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.setup_test_db`, `make.sqlx_prepare`, `make.validate_sqlx_metadata`, `make.tests_with_coverage`, `make.mutation_tests_diff`.

**Org dependencies:** S2.4 (database service and direct connection), S7.5 (PreSync migration Job), S36.32 (ephemeral install, the hook assertion).

**Depends on:** 16.3, 16.7

### Story 16.9: Drain, grace period and rolling restart under load

Org story S16.9; 3 days; GW-FR-17, GW-NFR-1.

**Tasks:**

- Chart test: preStop is the exec of `service drain`; grace is at least 120 and at least `DRAIN_PROPAGATION_DELAY` + `SHUTDOWN_GRACE_PERIOD` + 5 + 30 read from the same values.
- Load scenario for the rolling restart in `tests/Load/scripts/` using the harness of org S7.12 with long-lived HTTP/2 connections and fresh connections; record lost requests and the post-restart connection skew; an unprotected configuration file only.
- Run on test (one replica: expected brief unavailability recorded as the accepted case) and on prod (two replicas).

**Acceptance Criteria:**

- **Given** steady load through the edge, **When** a rolling restart runs on two replicas, **Then** no accepted request is lost and the error ratio stays under max(0.5 %, 2 times baseline).
- **Given** a grace period below 120 s or below the computed sum, **When** the chart tests run, **Then** they fail.

**Gates:** the chart test target, `make.smoke_load_tests`, the k6 harness run.

**Org dependencies:** S7.12.

**Depends on:** 16.8

### Story 16.10: ADR 0028 amendment and capacity measurement

Org story S16.10; 3 days; GW-FR-16 fulfilment, GW-FR-18, GW-NFR-2, GW-NFR-7. Also covers GW-FR-20 and GW-NFR-10. Absorbs issue #20.

**Tasks:**

- Measure in `api-gateway-test` and in `api-gateway` of the main cluster with the single-AZ values (the test run is off peak, because both namespaces share the three nodes): requests per CPU, p95 and p99 of `gateway_residence_seconds` by load, memory resident set with the mimalloc settings, connections per pod, the edge hop cost (direct to the ClusterIP versus through
  cloudflared and the edge; the Cloudflare leg is measured by the external probe of Story 16.14), the SSE and WebSocket heartbeat against the Cloudflare read limit of 100 seconds, node-loss behaviour of two replicas on the three nodes.
- Set `resources` in `values-test.yaml` and `values-prod.yaml`; record the measurement that decides the HPA (Story 16.17 applies the decision and the replica settings); if the edge hop needs larger k6 budgets for the deployed lane of Story 16.14, add `tests/Load/config.verify.json` with the measured values and the reason; check the memory fit against the org budget (0.50 GB for both gateway replicas) and raise any excess to the org plan (R27) with the numbers.
- Store the p95 budget in the PrometheusRule through `alerts.p95BudgetSeconds`.
- Accept ADR 0033 with the measured values; amend 0028, 0029 and 0031 with "amended by"; add the table of new "Protected-change requests" rows to `docs/operations.md`; write the capacity section.

**Acceptance Criteria:**

- **Given** the test namespace, **When** the load test runs off peak, **Then** requests are set from the measurement and the p95 budget is stored in the alert rules.
- **Given** prod with different capacity, **When** the measurement is repeated before exposure, **Then** the values are adjusted before any user can reach the gateway.
- **Given** ADR 0033, **When** reviewed, **Then** it states the retained invariants, the changed values, the amended reading of "no proxy on the hot path" (Cloudflare is a proxy on the hot path; the gateway keeps its own authorisation and rate limiting and trusts the client address only from the edge) and the measured cost of the edge hop.
- **Given** the measured resident set of `iam-gateway` and `iam-control`, **When** compared with the org budget (0.50 GB for the whole api-gateway service, both workloads), **Then** the fit or the excess is a recorded decision raised to the org plan (R27, S4.9), memory request equals limit and no CPU limit is set.
- **Given** the rendered chart, **When** the chart tests run, **Then** ServiceMonitors scrape 9092 and 8081 and the PrometheusRule holds the p95 budget, audit pending, certificate reload failure, revocation propagation and Kafka gate failure alerts; **Given** one node stopped on prod, **When** recovery is measured, **Then** the runbook records the recovery time of the two replicas.

**Gates:** `make.smoke_load_tests`, `make.docs_check`, the chart test target, the k6 runs.

**Org dependencies:** none beyond the cluster.

**Depends on:** 16.9

### Story 16.11: Cloudflare Tunnel path on prod with the real client address

Org story S16.11; 2 days; GW-FR-12, and the probe part of GW-FR-30. Users' TLS ends at Cloudflare, so the chain a client sees is Cloudflare's; the gateway's own origin chain is checked from inside the cluster by the post-sync smoke of Story 16.14 (T16.14.5).

**Tasks:**

- `scripts/probe/tunnel.sh`: from an external host, completes a TLS handshake to `api.<domain>`, calls an endpoint with a forged `CF-Connecting-IP` and a forged `X-Forwarded-For`, and reads the client address from the access record (or from `X-Forwarded-For` at a stub upstream) through the store of Story 16.4; the address must be the probing host's.
- Build the script on the read-only helper `scripts/verify/readonly.sh` of Story 16.14 (the handshake and `GET` calls only; any other method exits 2), so that one helper serves this one-off P2 entry check and the prod post-sync smoke and one-minute probe that Story 16.14 adds. The dependency runs one way: this story uses the helper, and Story 16.14 does not use this script.
- Record the result in `docs/operations.md`; when the trusted header is missing or can be forged, or the certificate reload is missing, record that the P2 entry is blocked and the org edge fallback ADR applies.

**Acceptance Criteria:**

- **Given** prod, **When** a client calls `api.<domain>` through Cloudflare, **Then** the access record shows the client address and a forged `CF-Connecting-IP` or `X-Forwarded-For` from the client does not change it.
- **Given** the trusted header missing or spoofable, or the certificate reload missing, **When** the check runs, **Then** it fails with the reason and the P2 entry is recorded as blocked.
- **Given** the script asked to send a method other than `GET` or `HEAD`, **When** it runs, **Then** it refuses through the helper and exits 2 without sending anything.

**Gates:** the probe script run on prod, `make.docs_check`.

**Org dependencies:** S3.7 (proxied records at the tunnel), S3.2, S26.5, S16.14.

**Depends on:** 16.5, 16.6, 16.14

### Story 16.12: RDS dump and restore branch (A1-false)

Org story S16.12; 3 days, human-only freeze and switch; GW-FR-19. Executed only if the P0 inventory (org S30.3) records a live gateway store.

**Tasks:**

- Rehearsal procedure and one-off Job templates behind `restore.enabled=false`: `pg_dump` from the legacy network, `pg_restore` into `gateway` in `pg`, counts and checksums per table, the security audit chain verification (`GET /api/security-audit-events/chain-verification`) with the anchors, relay epoch bump and outbox republish through the resync.
- The gateway has no queue to drain (SQS carried only a probe), recorded as a deviation from the org checklist; freeze through the documented write mode of the management API.

**Acceptance Criteria:**

- **Given** a restored snapshot copy, **When** the dump and restore run, **Then** counts and checksums match, the audit chain verifies valid and the freeze is 15 minutes or less.
- **Given** a freeze over 15 minutes, **When** measured, **Then** the route is rolled back and the old store stays authoritative.

**Gates:** the rehearsal record, `make.docs_check`.

**Org dependencies:** S30.3.

**Depends on:** 16.8

### Story 16.13: Tilt fragment, local values, documentation and architecture model

Org story S16.13 (added to the org plan from this bundle); 2 days; GW-FR-25, GW-FR-26. Also covers GW-NFR-11. The org layout requires a Tilt fragment; the documents and the model must match the new deployment.

**Tasks:**

- `deploy/Tiltfile` fragment and `values-local.yaml` for the org's k3d, with a self-signed issuer and the client-address header that a stand-in for cloudflared sets at the local edge.
- Sync `docs/operations.md` (namespace `api-gateway`, `kubectl` runbooks, chart commands), `docs/environment.md`, `docs/getting-started.md`, `README.md`, `docs/adr/README.md` (ADRs 0033 to 0037), `workspace.dsl` (edge, PostgreSQL, Kafka, Valkey, VictoriaLogs, cert-manager, Argo CD).
- Report any failure of `scripts/check-docs.sh` or `scripts/check-invariants.sh` on the new layout as PC-6.

**Acceptance Criteria:**

- **Given** the org's local cluster, **When** the Tilt fragment runs, **Then** the gateway answers `GET /ping` on the local host.
- **Given** the documents, **When** the documentation gate and the architecture-model gate run, **Then** both pass and no document names a removed command, variable or path.

**Gates:** `make.docs_check`, `make.validate_architecture_model`, `lint-repo`.

**Org dependencies:** E10 (local development).

**Depends on:** 16.3, 16.8

### Story 16.14: Post-deploy gate: the test verify Job, the prod post-sync smoke and the nightly suites

Org story S16.14; 4 days (org 3, +1 for the prod smoke, the one-minute probe and the nightly profile, which the org places in S36.4 and S36.5 for other services); GW-FR-29, GW-FR-30, GW-NFR-12. Also covers GW-NFR-13 for the test lanes named in `implementation-readiness.md`. Layers 2 and 3 of the delivery test gate (decision P-D6); layer 1 is task T16.2.5. Today every gateway test runs in CI on a pull request or a push (`tests.yml`, `contracts.yml`, `load-tests.yml`) and none runs against a deployed gateway, because the repository has no delivery pipeline (gap G-I, audit row GW-P-11). ADR 0037 records the design.

**Tasks:**

- **T16.14.1** Package the deployed suite as one verify image. `deploy/verify/Dockerfile` is a multi-stage build that takes the k6 binary from the pinned `K6_IMAGE` and runs on the pinned `SCHEMATHESIS_IMAGE` (both in `make/tool-versions.mk`, so no new pin) and adds `bash`, `curl` and `jq`; it copies `deploy/verify/run.sh`, `tests/Load/`, `.github/openapi-spec/spec.yaml`,
  `scripts/verify/` and `scripts/drill/kafka-restore-check.sh`, the script that the `kafka-state-check` Job of Story 16.18 runs from this image. `deploy/verify/run.sh <profile>` runs the lanes of a profile (`verify`, `smoke`, `nightly`), runs every lane even after one fails, writes `reports/summary.json` and exits 1 when a lane is red or did not run. `publish.yml` builds and
  signs the image next to the service image, by digest, from the same commit. The new targets `verify-image` (build) and `verify-run` (run against `VERIFY_BASE_URL`, local k3d included) go to `make/service.mk` and `docs/make-targets-service.md`. The Gherkin scenarios of `features/iam_gateway_*.feature` start their own fake upstream and database, so none can target a deployed
  gateway as it is; the deployed lane is the smoke of T16.14.2, which checks the same behaviours, and the Gherkin suite stays bound to layer 1 (`make.e2e_tests` inside `make ci`).
- **T16.14.2** Add the deployed smoke, Schemathesis and the k6 smoke. `tests/Load/scripts/verify-smoke.js` (k6, functional checks, threshold `checks` at 100 %) calls the routes of the host `verify.<test-domain>` (a first-level host of the test zone, covered by Cloudflare's Universal certificate) that `scripts/verify/seed.sh` registers through the management API (modelled on
  `scripts/ci/gateway-load-seed.sh`) in front of a test-only stub upstream (`scripts/ci/gateway-load-stub.py` as the Deployment `verify-stub`, values-test only): a proxied REST call by a token that holds the key is relayed unchanged; the same call without a token is 401 and with a token that lacks the key is 403 with a reason code; a proxied GraphQL query is relayed and
  `validateAccess` on the decision path answers `allowed` and `permission_missing` for two seeded checks; a rate-limited route answers 429 on the second call inside its window; an SSE stream through the canary Service stays open across two heartbeats; `GET /api/health` of `iam-control` is 204 and `GET /ping` of the gateway is 200. Schemathesis runs the flags of
  `scripts/schemathesis-iam.sh` (`--checks all --phases=examples,coverage`, the same as CI, never fewer) against `iam-control` with the token of the test principal. The Job runs in `api-gateway-test`; its pods carry the labels `app.kubernetes.io/name: iam-verify` and `app.kubernetes.io/component: verify` and run as the ServiceAccount `iam-verify`. It calls `iam-control` on port
  8081 (the management API for `seed.sh` and Schemathesis, and `/api/health`) and the gateway on 9091 (the decision path) and 9092 (`/ping`), and the canary Service of the gateway on its public port. The default-deny policy admits none of that, so `values-test.yaml` carries the full rule set of the verify pods (selected by both labels in `api-gateway-test`). Ingress: they are
  admitted to TCP 8081 of the `iam-control` pods and to 9091, 9092 and 8443 of the gateway pods, and nothing else; no flow is admitted into the verify pods. Egress: TCP 8081 to the `iam-control` pods; TCP 9091, 9092 and 8443 to the gateway pods; TCP and UDP 53 to the cluster DNS; the Kubernetes API (TCP 6443 on the server addresses that the platform publishes as a value, for
  the EndpointSlices and pods of Task T16.14.4); and the reports location of org S36.2. The gateway pods also need egress to the `verify-stub` pods on the port of the stub, and the `verify-stub` pods admit ingress from the gateway pods on that port and from nothing else, in the test values only. The prod render contains none of these rules (helm-unittest). The k6 smoke runs the
  scenarios `health`, `gateway-proxy` and `iam-management` with the k6 binary on the same scripts
  and arguments as `tests/Load/execute-load-test.sh` (that script starts a container itself, which a Job cannot do) and the budgets of `tests/Load/config.json.dist`, the same as the CI smoke, which the image installs as the local `config.json`. A separate `tests/Load/config.verify.json` exists only if the edge-hop measurement of Story 16.10 shows that the deployed lane needs
  larger budgets; then it is added in that story and the image installs it instead. No budget is raised to make a run pass, `tests/Load/config.json.dist` is not touched and the protected `tests/Load/utils/thresholdsBuilder.js` is not touched.
- **T16.14.3** Add the test-route guard. `scripts/verify/guard.sh` runs first and exits 2 unless `VERIFY_HOST` matches `^verify\.` under the test domain and every route that `seed.sh` writes carries that host. The verify values (`verify.enabled`, `verify.host`, the stub upstream, the test signing key `verify-signing-key` as a SealedSecret whose public half is added to the test `JWT_PUBLIC_KEYS_FILE`, and the allow-listed ServiceAccount `iam-verify` of Story 16.7) live in `values-test.yaml` only. A helm-unittest case fails when the prod render contains any of them, and `values.schema.json` rejects `verify.enabled=false` in `values-test.yaml`, so a service without the Job fails.
- **T16.14.4** Prove that the Job tests the revision under analysis. The Job calls the canary Service of the Rollout when the library chart renders one, reads the EndpointSlices and pods behind it (a namespace Role of the Job's own ServiceAccount with `get` and `list` on those two kinds, nothing cluster-wide) and fails before any lane runs when an endpoint runs an image digest other than the one in `deploy/chart/release.yaml`. When the library renders no canary Service, raise that as a finding to org S7.2 and read the pods of the new ReplicaSet by their `rollouts-pod-template-hash` label. Record the choice in ADR 0037.
- **T16.14.5** Add the prod post-sync smoke and the probe. `scripts/verify/readonly.sh` (the origin handshake and the chain comparison against the Secret `iam-gateway-tls`, made against the gateway Service from inside the cluster because users' TLS ends at Cloudflare, and `GET` or `HEAD` calls only; every other method and every call to the management API exit 2) is the helper
  that Story 16.11 reuses. Values `postSync.smoke` render a read-only Job of the verify image with the profile `smoke` as a step of the canary analysis (org S36.4): `GET /ping`, the handshake and chain check, and the `GET` routes listed in `probes.routes`, each with the status and the marker (a response header or a body fragment) that the values name. Its NetworkPolicy allows
  egress to the gateway Services and TCP and UDP 53 to the cluster DNS, and nothing else; the pod has no Kubernetes API access, and the chain comparison reads the item `tls.crt` of the Secret `iam-gateway-tls` mounted through an `items` projection (the public certificate only, never `tls.key`) (the chain check and the `GET` calls go to the origin listener, and the chart's
  ingress rule admits the pods labelled `app.kubernetes.io/component: smoke` to 8443 and 9092 of the gateway and nothing else). The origin handshake and the `iam-gateway-tls` chain comparison run in-cluster only, against the gateway Service and the mounted Secret, because users' TLS ends at Cloudflare and an external client sees Cloudflare's chain. The external probe set of org
  S9.8 is defined separately and runs once a minute from outside through Cloudflare and lists only the public `GET` routes of `probes.routes`, each with the status and the marker that the values name; it has no handshake or chain check, and no `GET /ping`, which the gateway serves on its probe port 9092 and not on a public route. When real traffic is below the minimum of the
  analysis, the probe traffic supplies the signal and no data at all is inconclusive (org S36.6).
- **T16.14.6** Add the nightly profile. The CronJob `verify-nightly` (values-test only, `30 2 * * *`) runs the same image with the profile `nightly`; its Job pods carry the labels `app.kubernetes.io/name: iam-verify` and `app.kubernetes.io/component: verify` and run as the ServiceAccount `iam-verify`, so the rules of Task T16.14.2 cover them and no second rule set exists. It
  runs the verify lanes, Schemathesis with a larger example count, and the `average` profile of `health` and `iam-management`. The `average` profile of `gateway-proxy` joins it only when Story 16.10 shows that the test node holds it, and `stress` and `spike` never run on the shared test node. A failed Job raises the alert `VerifyNightlyFailed`, which alert-bridge turns into one
  issue that the next red night updates (org S9.4).
- **T16.14.7** Seed a fault in each layer. `tests/k3d/verify/` (new, unprotected) holds one k3d test per fault: a route whose guard key is not granted (smoke red), a stub upstream that answers 500 (Schemathesis red), a latency above the budget (k6 red), an endpoint with another digest (T16.14.4), a chart without the verify Job, and a red prod smoke after a sync (abort and
  return to the previous digest). `chart-k3d-test` runs them, and a Bats case for the read-only helper joins the request PC-5. Next to the denial checks of Story 16.4 it adds the positive connection test of the verify Job: a pod with the labels of T16.14.2 reaches 8081 of `iam-control`, 9091 and 9092 of the gateway, and an unlabelled pod of the same namespace does not.

**Acceptance Criteria:**

- **Given** a broken route policy in test (a seeded route whose guard key is not granted), **When** the verify Job runs, **Then** it fails, the `deploy/verify` status is failure and the `deploy/prod` ref does not advance.
- **Given** the default-deny policy installed in `api-gateway-test`, **When** the verify Job pod calls 8081 of `iam-control` and 9091 and 9092 of the gateway, **Then** every connection is admitted, and **Given** a pod of the same namespace without the verify labels, **Then** the same calls are denied.
- **Given** the verify Job, **When** it runs, **Then** it uses test routes only: it exits 2 for a host outside `verify.<test-domain>`, and no verify value, test key or stub upstream appears in the rendered prod chart.
- **Given** a seeded failure in the deployed smoke, in Schemathesis and in the k6 smoke, **When** the Job runs, **Then** each one makes the Job fail on its own and the report names the lane.
- **Given** a verify Job that misses its deadline, runs with no data or cannot reach the cluster, **When** the analysis ends, **Then** `deploy/verify` is failure and never success; **Given** a chart whose values declare no verify Job, **When** `promote.yml` runs, **Then** `deploy/verify` is failure.
- **Given** an endpoint of the Service under analysis that runs a digest other than the one in `release.yaml`, **When** the Job starts, **Then** it fails before any lane runs.
- **Given** a red smoke Job after a prod sync, **When** it ends, **Then** the Rollout aborts and the previous digest serves.
- **Given** the prod smoke asked to send a write method or to call the management API, **When** it runs, **Then** it exits 2 without sending the request.
- **Given** a canary with no real requests, **When** the probe fails or no data arrives before the deadline, **Then** the analysis is inconclusive and the Rollout aborts, and it never passes.
- **Given** a red nightly run, **When** it ends, **Then** one issue with the report link is opened, and **Given** the next night is red too, **Then** the same issue is updated and no second one opens.

**Gates:** `make.docs_check`, `make.validate_invariants`, `lint-repo` (shell, Dockerfile and workflow lint), `make.smoke_load_tests` (the existing CI lane stays as it is), the chart and k3d targets, the new `verify-image` and `verify-run` targets.

**Org dependencies:** S36.2 (verify Job template and `deploy/verify`), S36.1, S36.4 and S36.6 (prod smoke and canary signal), S9.8 (probes), S9.9 (synthetic load), S7.4 (AnalysisTemplates), S8.5 (promotion selection).

**Depends on:** 16.3, 16.7

### Story 16.15: Access-decision archive and retrieval

Org story S16.15; 3 days (org 2, +1 for the retention answer of the API); GW-FR-31, GW-NFR-13 (audit row GW-P-33). Decision P-D3 replaces the earlier decision D-1: VictoriaLogs keeps its hot window of 3 days in prod and 2 days in test, and the platform pipeline (org S36.15 with the locked buckets of S36.13) archives the access lane for 365 days and the audit lane for 400 days. This story makes the two lanes selectable, tells the API where the hot window ends and writes the retrieval path.

**Tasks:**

- **T16.15.1** Label the two lanes. The audit lane reaches the store by the gateway's own push and the access lane by stdout (ADR 0019). Extend the VictoriaLogs integration test of Story 16.4 to assert that each lane is selectable by a `lane` field, and add the field to the stdout line of the access lane if it is missing (a log-format addition, no contract change). Write the lane contract and the retention classes in a new section "Access-decision archive" of `docs/operations.md`.
- **T16.15.2** Add the sink. Chart values `logArchive.lanes` (`access.retentionDays: 365`, `audit.retentionDays: 400`) render the ConfigMap `iam-log-archive`, which the pipeline of org S36.15 selects by label; helm-unittest rejects a value below 365 or 400 and a missing lane. Because the audit lane is pushed to the store and not written to stdout, the pipeline takes it from the
  store (decision Q-7): a scheduled export per lane through the pipeline's HTTP source, which keeps the pipeline out of the audit-or-deny path. Each run starts from the oldest missing day inside the hot window (not from the day after the last archived object, which would skip a day that failed while a later one succeeded) and exports the days in order up to yesterday. It stops
  at the first day that fails, so the archived days stay contiguous and every later run retries that day first. A day must be archived before the hot store drops it (72 hours in prod, 48 in test), so the run reports the hours left for the oldest missing day. The export of a day is idempotent: an object of a lane and day that exists with the same record count is skipped. The
  buckets are locked and refuse an overwrite, so an object with a wrong record count is never rewritten: the run writes the corrected object under a new versioned key (`<lane>/<day>.v2`, then `.v3`) and raises `AccessLogArchiveMismatch`. No mutable manifest exists, because the lock would refuse to update it too: the highest `vN` of a day is the current object, and the retrieval
  script of Task T16.15.3 picks it. A missing record is found by a separate verify pass over the hot window (`archive-export.sh --verify`), which computes the union of the archive and the store for every archived day, whatever the counts, for fully retained days (a day whose 24 hours all lie inside the hot window) and for the day that the window start cuts partly (72 hours in prod, 48 in test).
  One rule covers every version write: a new version holds every record of the highest existing version (by record id).
  `--verify` reads the highest `vN`, takes the union with the store records and writes `v(N+1)` only when the union is a strict superset of `vN`; it never writes from the store or from a partial export alone. Every day of the hot window, full or cut, follows this rule whatever its counts.
  The counts do not decide, the union does.
  When the union adds no record, no version is written: a cut day whose first object was written before the cut is flagged `partial` and raises no `AccessLogArchiveMismatch`, because a lower store count is expected there, while a fully retained day whose store count is lower than its archived count raises `AccessLogArchiveMismatch`,
  and a full day whose records equal the archive raises nothing and writes no version.
  When the union adds records, the run writes `v(N+1)` with the full union and raises `AccessLogArchiveMismatch`, whatever the counts: archive {a,b} and store {b,c} have equal counts, yet the union adds c.
  This holds for a cut day too: a cut day whose store count is at most its archived count but whose union still adds records raises `AccessLogArchiveMismatch`, so the alert fires whenever the union adds records. `v(N+1)` keeps every record of `vN`, because the store may already have lost earlier records of that day. The driver is
  `scripts/ops/archive-export.sh --lane <access|audit>` (new, unprotected), which the pipeline's
  schedule calls; the store-based HTTP path stays. Agree the export interface with the owner of org S36.15 before the story starts. The alert `AccessLogArchiveLag` fires when the object of yesterday is missing at 04:00 UTC or any earlier day of the hot window is
  missing, names the oldest missing day, stays active while any day of the hot window is missing, clears only when the set of missing days is empty, and never changes audit-or-deny.
  The expired days are found from three kinds of create-only objects per lane, none ever rewritten, which the lock allows: `<lane>/_state/started` with `archive_started_on`, `<lane>/_lost/<day>` for each lost day and `<lane>/_ack/<day>`, written by the runbook step that acknowledges a lost day.
  Every one of these writes is create-only (a conditional PUT with `If-None-Match: *`): "already exists" counts as success followed by a re-read, and a bucket-lock refusal of a second write is not a run failure.
  The first attempt of a run on a lane writes `started`, before any export, as the oldest hot-window day at that moment. `started` is kept for the life of the lane and is written again create-only if it is missing; markers and acks are kept for at least the retention of the lane.
  The watermark is derived, never stored: it is the last day of the run of days, from the scan start, that each have an object or a lost marker. Agree these objects with the owner of org S36.15.
  Each run scans, before it exports, every day from max(`archive_started_on`, today minus `retentionDays` plus 1, watermark plus 1) to the day before the hot-window start, so a day past the retention horizon is never checked and a new lane starts with no alert.
  A day with neither an object nor a marker gets its `<lane>/_lost/<day>` marker written first; the run then exports the gauge `archive_lost_days`, the number of lost markers with no `_ack` object.
  The alert `AccessLogArchiveDayLost` fires while the gauge is above 0 and names the oldest unacknowledged day. The state is derived from the markers, so a second run writes no new marker and the alert stays until `_ack/<day>` exists.
  A crash before the marker leaves the day unmarked for the next run to find, and a crash after it leaves the marker that the next gauge counts, so the alert is neither duplicated nor dropped. An exporter outage longer than the hot window marks every lost day on the next run.
  A day that has left the hot window without an object cannot be recovered by a run: it raises its own alert `AccessLogArchiveDayLost`,
  and so does a day whose first object (`v1`) is written after the hot window has already cut into it (the retries failed until the cut), which also gets its marker: that object holds only the surviving records, matches the store and still marks the day as lost, never `partial` or healthy,
  and the alert stays while later versions follow the union rule. A full day whose first object is written before the cut is unchanged. The alert is separate from `AccessLogArchiveLag` (which concerns days still
  in the hot window), and the alert stays until an operator acknowledges it in the runbook, which writes `_ack/<day>`. Tests of the driver against a
  stub store and a fixture archive in `tests/fixtures/archive/` cover these cases: day D fails and the next run succeeds, and the archive then holds the objects for D and D+1; day D fails while D+1 would have succeeded in the same run, and that run archives neither (it stops at D), so the alert names D, and the next run archives D and then D+1; an existing object with a wrong
  record count is left in place, the verify pass writes `v2` as the superset union and `AccessLogArchiveMismatch` fires; a cut day archived before the cut, whose store count is at most its archived count and whose union adds nothing, is flagged `partial`, raises no `AccessLogArchiveMismatch`, gets no new version and its object stays current; a fully retained day gets `v(N+1)` only
  when the union is a strict superset of `vN`, whatever the counts;
  a full day with equal counts (archive {a,b}, store {b,c}) gets `v(N+1)` and `AccessLogArchiveMismatch` fires; a healthy full day whose records equal the archive gets no version and raises no alert; a full day whose store count is lower than its archived count and whose union adds nothing gets no version and raises `AccessLogArchiveMismatch`;
  a cut day whose union adds records (the store count greater than, equal to or lower than the archived count: archive {a,b} with store {b,c} is the equal-count case) raises `AccessLogArchiveMismatch` and gets `v(N+1)` that holds every record of `vN` plus the store records; a
  day that leaves the hot window with no object raises `AccessLogArchiveDayLost`, which stays until acknowledged; a day whose `v1` is first written after the hot window has cut into it (export failed until the cut) raises `AccessLogArchiveDayLost` although the object matches the store, is never flagged `partial`, and stays lost; a full day first exported before the cut raises no loss alert;
  an outage of three days longer than the hot window writes one marker for each lost day and the gauge is 3; a second run writes no new marker and the alert stays; an `_ack` for one day lowers the gauge to 2; a crash before the marker and a crash after it each end with the right gauge after the next run; days before `archive_started_on` never alert;
  a day past the retention horizon is never checked; a second create-only write that the lock refuses is no failure; the watermark advances past marked days.
- **T16.15.3** Write the retrieval steps. `scripts/ops/archive-fetch.sh --lane <access|audit> --day <YYYY-MM-DD> [--decision-id <id>]` (new, unprotected) lists the objects of the day and takes the highest version `vN` and prints the matching decision; the runbook "Retrieve a decision older than the hot window" is added to `docs/operations.md`; the script is tested against a
  fixture archive in `tests/fixtures/archive/`.
- **T16.15.4** Add the retention-bound answer. The new variable `ACCESS_LOG_HOT_RETENTION` of `iam-control` (read in `crates/service/src/config/access_log_query.rs`, enforced beside the `ACCESS_LOG_QUERY_MAX_RANGE` rule of `crates/authorization/iam/application/src/query/get_access_decisions.rs`; a duration; the chart sets `72h` in prod and `48h` in test; unset means no bound in `dev` and `test`; `check-config` refuses a value below `ACCESS_LOG_QUERY_MAX_RANGE`) is documented in `docs/environment.md`. `GET /api/access-decisions` and its GraphQL counterpart answer a `from` earlier than now minus the bound with 422 (`VALIDATION_FAILED` in GraphQL) and a problem document that names the bound and the runbook anchor. This is a contract change that this story makes: the OpenAPI description and the snapshots are regenerated, and `features/iam_logs.feature` gains the scenario.

**Acceptance Criteria:**

- **Given** an access-lane and an audit-lane record of one day, **When** the day ends and the export has run, **Then** each is in the archive object of its lane and day and the object count equals the record count.
- **Given** the hot store at 3 days, **When** the audit endpoint is queried for a decision older than the hot window, **Then** the answer is 422 that names the bound and the runbook, and the runbook retrieves the decision from the archive.
- **Given** an export that fails for day D and a later successful run, **When** the run ends, **Then** the archive holds the objects for D and for D+1, each with its record count, and the alert has cleared; **Given** a run in which D fails and D+1 would succeed, **Then** the run archives neither, the alert stays active and names D.
- **Given** an archived day whose archive lacks records that the store holds, **When** the next export runs, **Then** the object is not overwritten, the verify pass writes the next version, `AccessLogArchiveMismatch` fires, and `archive-fetch.sh` reads the highest version;
  **Given** the archived day (first object written before the cut) that the hot-window start cuts partly, whose store count is at most its archived count and whose union adds nothing,
  **When** the verify pass runs, **Then** the day is flagged `partial`, no mismatch is raised and no version is written; **Given** a cut day whose union adds records, whatever the counts (archive {a,b} and store {b,c} included), **Then** a mismatch is raised and the next version holds every record of the highest version plus the store records, and no version is written when the union adds none;
  **Given** a healthy full day whose records equal the archive, **Then** no version is written and no alert fires.
- **Given** an exporter outage longer than the hot window, **When** the next run starts, **Then** each expired day without an object gets a lost marker, the gauge counts them and `AccessLogArchiveDayLost` fires; a second run writes no new marker and the alert stays until `_ack` exists for each day; **Given** days before `archive_started_on` or past the retention horizon, **Then** they never alert;
  **Given** a day that left the hot window without an archived object, or whose first object was written after the hot window cut into it, **When** the alerts are evaluated, **Then** `AccessLogArchiveDayLost` fires, separately from `AccessLogArchiveLag`, and stays until an operator acknowledges it, even though the late object matches the store.
- **Given** a values file with an access retention below 365 days or an audit retention below 400, **When** the chart tests run, **Then** they fail.
- **Given** the archive target unreachable, **When** the audit lane is pushed, **Then** audit-or-deny behaves as before (the store acknowledgement decides) and `AccessLogArchiveLag` fires after its delay.
- **Given** a fixture archive with an object one year old, **When** `archive-fetch.sh` runs for that day and a decision id, **Then** it prints the record, and **Given** a day without an object, **Then** it exits 1 and names the day.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, `make.validate_contract_snapshots`, `make.validate_configuration`, `make.docs_check`, the chart test target, the shell lint through `lint-repo`.

**Org dependencies:** S36.15 (archive pipeline), S36.13 (locked buckets on Cloudflare R2).

**Depends on:** 16.4

### Story 16.16: Gateway saturation, replica and policy-state alerts

Org story S16.16; 2 days; GW-FR-32 (audit rows GW-P-30 and GW-P-35). Story 16.10 stores the p95 budget, audit pending, certificate reload, revocation propagation and Kafka gate alerts; this story adds the availability rules and the gateway dashboard. Alerts reach Slack and a GitHub issue (decision P-D4), and the dashboard is a Perses object (decision P-D5).

**Tasks:**

- **T16.16.1** Write the rules in `deploy/chart/templates/prometheusrule-availability.yaml` with the thresholds in `alerts.availability.*`: `IamGatewayReplicasNotReady` (ready replicas of a Rollout below its declared count for 5 minutes, for `iam-gateway` and `iam-control`; not rendered when the declared count is 1, which is the test value); `IamGatewaySaturation` (CPU above 80 % of the request, working-set memory above 90 % of the limit, or the p95 of `gateway_residence_seconds` above 80 % of `alerts.p95BudgetSeconds`, each for 10 minutes); `IamPolicyStateStale` (`policy_fresh` at 0 on any pod for 2 minutes, `policy_proof_age_seconds` above 80 % of `FRESHNESS_HARD_BOUND`, or `outbox_oldest_unpublished_seconds` above a values threshold that Story 16.10 sets from its measurement). Each rule carries `severity`, `service` and a `runbook_url` that names a heading of `docs/operations.md`.
- **T16.16.2** Add the dashboard values `dashboards.gateway` that the library dashboard of org S36.19 consumes (a local template until S36.19 is merged): decisions by outcome (`gateway_decisions_total`), residence p95 and p99, upstream round trip, policy freshness and applied version, audit pending, rate-limit store degraded and latency, open streams, ready replicas, the Rollout step and the last verify result.
- **T16.16.3** Test the rules. `deploy/chart/tests/rules/` holds one firing series and one quiet series per rule, run by the new target `chart-rules-test` of `make/service.mk` with the rule-test tool that org S36.38 pins (PC-2 for the pin); add the section "Alerts" with the runbook headings to `docs/operations.md`.

**Acceptance Criteria:**

- **Given** one ready `iam-gateway` replica in prod where two are declared, **When** the rule runs for 5 minutes, **Then** an alert fires.
- **Given** healthy replicas, **When** the rule runs, **Then** nothing fires.
- **Given** the test values with one replica, **When** the chart renders, **Then** the replica rule does not exist, so one ready replica in test never alerts.
- **Given** CPU at 85 % of the request, memory at 92 % of the limit or a p95 at 85 % of the budget for 10 minutes, **When** the rules run, **Then** each saturation alert fires, and **Given** 70 %, **Then** none fires.
- **Given** a pod whose `policy_fresh` is 0 for 2 minutes or an unpublished outbox row older than the threshold, **When** the rules run, **Then** the stale-state alert fires.
- **Given** every alert of the chart, **When** the chart tests and the documentation gate run, **Then** each has a `severity` and a `runbook_url` that names an existing heading.
- **Given** the chart, **When** it renders, **Then** one dashboard object carries the panels of T16.16.2.

**Gates:** the chart test target, `chart-rules-test`, `make.docs_check`.

**Org dependencies:** S36.19, S36.18 (dashboards), S36.38 (rule-test tool), S9.2, S9.4.

**Depends on:** 16.10

### Story 16.17: Gateway replicas and autoscaling inside the budget

Org story S16.17; 1 day; GW-FR-33, GW-NFR-14 (audit rows GW-P-35 and GW-P-26). It applies the measurement of Story 16.10: six to nine pods in three zones become two in prod and one in test, an accepted residual of decision P-D7 that this story makes measurable.

**Tasks:**

- **T16.17.1** Set the replicas and the HPA. `values-prod.yaml` sets `gateway.replicas: 2`. The decision of Story 16.10 is either `gateway.autoscaling.enabled: true` (`minReplicas: 2`, `maxReplicas` as far as the 0.50 GB of the service allows for both workloads together, target CPU from the measurement) or `enabled: false` with the manual scale path (a values change through git and the measured pod start time) in `docs/operations.md`. `values.schema.json` rejects a `maxReplicas` below `replicas`, and a helm-unittest case renders a values file above the budget so that the render-sum check of org S4.9 fails; the PodDisruptionBudgets stay.
- **T16.17.2** Run the harness. The harness of org S7.12 (Story 16.9) gets two drills, `scripts/drill/pod-loss.sh` and `scripts/drill/edge-pod-loss.sh` (new, unprotected), run on prod before exposure: delete one `iam-gateway` pod under steady load, and delete one edge pod under steady load through the tunnel with long-lived HTTP/2, SSE and WebSocket clients; a second run
  deletes one cloudflared pod. Cloudflare keeps routing through any healthy tunnel connector and no DNS record changes, so no DNS time-to-live applies. Record the numbers in `docs/operations.md` and append the edge-pod number to ADR 0033, and hand the recovery values to the availability record of org S36.44. On test, where there is one gateway replica, only the gateway-pod
  drill runs and its brief outage is the recorded accepted case.

**Acceptance Criteria:**

- **Given** two replicas, **When** one is deleted under steady load, **Then** requests continue through the other and the error ratio stays under max(0.5 %, 2 times baseline).
- **Given** requests or a `maxReplicas` above the budget, **When** CI renders, **Then** the check fails and names the add-on `api-gateway`.
- **Given** the decision is no HPA, **When** the chart renders, **Then** no HorizontalPodAutoscaler exists and the runbook states the manual scale path with the measured start time; **Given** the decision is an HPA, **Then** its minimum is 2 and its maximum fits the budget.
- **Given** steady load through the tunnel and one edge pod deleted, **When** the run ends, **Then** the error ratio stays under max(0.5 %, 2 times baseline) through the surviving edge pod, clients of the lost pod reconnect within the measured reconnect time, every long-lived stream closes and reconnects with none silently stalled, and the numbers are in ADR 0033; **Given** one
  cloudflared pod deleted, **Then** the same bound holds through the other replica.

**Gates:** the chart test target, the harness runs on prod, `make.docs_check`, the shell lint through `lint-repo`.

**Org dependencies:** S4.9 (memory budget), S7.12 (harness).

**Depends on:** 16.10

### Story 16.18: Scheduled Kafka policy-state drill

Org story S16.18; 1.5 days (org 1, +0.5 for the Kafka grant, the consumer group, the fixture update and three criteria); GW-FR-34, GW-NFR-14 (audit row GW-P-36: prod runs three brokers at replication factor 3 and test runs one broker at replication factor 1; the accepted residual of decision P-D7 is the single EU site).
The org restore drills (org S22.3 and S38.8) restore only PostgreSQL and run on the rehearsal cluster, so no platform drill can start a Kafka check. The gateway therefore owns its own weekly drill: a CronJob in `api-gateway-test` on the main cluster resyncs the live test state topic from the producer's PostgreSQL database and runs the state check of Story 5.4, so the check cannot go stale.
Test data is synthetic, so the live topic may be rebuilt. There is no Kafka backup to restore from: the org plan recovers the `iam.*` topics by replication factor 3 and replay from the producer's database (org strategy 3.9 and 10.6).

**Tasks:**

- **T16.18.1** Add the weekly drill. The CronJob `kafka-state-check` in `deploy/chart/templates/cronjob-state-check.yaml` renders when `drills.stateCheck.enabled` is true (`values-test.yaml` only) and runs weekly (`17 3 * * 0`) in `api-gateway-test` on the main cluster,
  with the verify image of Story 16.14. Each run resyncs once: (1) it records the end offset of `iam.events.v1` and starts the resync of the live state topic through the existing path of the runbook "Resync the policy state" (Story 7.10, `POST /api/policy-resyncs`),
  the same path that the scheduled mode of Story 5.4 uses: `iam-control` is the producer and republishes the complete current policy from PostgreSQL as a new log epoch, which is the org's Kafka recovery path (replication factor 3 plus replay from the producer's database,
  org strategy 3.9 and 10.6 item 5); (2) waits for the bulk operation to reach `completed`; (3) polls the `__head` version of the live state topic every 5 seconds for at most 120 seconds after `completed`, because the relay may publish the last chunk after the bulk operation completes (a partition-assignment read with no consumer group, so it commits no offset),
  and ends 1 with the gap only if the version still differs from the committed version of the control plane when the bound expires,
  so a replay that stops short is a red drill and never a vacuous pass, and a late relay is no false alarm; and (4) runs the new mode `--scheduled` of `scripts/drill/kafka-restore-check.sh` (Story 5.4), the non-destructive part,
  which starts no resync of its own and takes the bulk operation of steps (1) and (2): version equality on every pod and the wait for a fresh anchor. That wait is the same check as the Job's read of `iam.events.v1` below, not a second one. The batched anchor verification and the destructive recreation of the live state topic stay the human drill of Story 5.4. Anchor freshness,
  without held anchors in the Job: the held anchors are kept by the external audit pipeline outside the database owner's control (`docs/operations.md`, step 5 of the database role setup), and nothing documented lets a Job read them, so the Job holds none and compares none. The comparison of held anchors with the chain stays with the pipeline's existing verifier,
  which passes them to `GET /api/security-audit-events/chain-verification`. The Job checks freshness only: it reads `iam.events.v1` through a narrow Kafka READ grant with its own consumer group `iam-state-check`, starting at the offset recorded before step (1),
  and passes when an `iam.security_audit.anchored` event arrives within `MAINTENANCE_INTERVAL` (default 10 minutes) plus a margin; otherwise it ends 1 with `anchor_stale`. It never reports an anchor as verified. The pods carry the labels `app.kubernetes.io/name: iam-state-check` and `app.kubernetes.io/component: drill` and run as the ServiceAccount `iam-state-check`,
  which joins the allow-listed ServiceAccounts of Story 16.7 and is mapped to a service principal `iam-drill` (seeded by `iam-bootstrap --principal iam-drill=<serviceaccount> --role iam-drill=policy-drill` in test: the role `policy-drill` of Story 16.7 holds the permissions to start a policy resync, to read bulk operations (the catalogue-wide action `bulk_operation.read`,
  key `rest:iam:GET /api/bulk-operations/{id}`, as operators hold it,
  not limited to its own operation) and to read the policy status that steps (3) and (4) poll, and no route,
  upstream, role or other right).
  The Kafka user of the Job, in test only, has READ on the live state topic, READ on `iam.events.v1` and READ on the group `iam-state-check`, and nothing else (no write, no create,
  no other topic or group). This task adds the test-only principal `kafka-state-check` to `tests/fixtures/kafka-principals.json` (Story 5.6) and updates the invariant of Story 5.6: gateway principals read only the state topic, except the test-only `kafka-state-check` principal, which also reads `iam.events.v1` with the group `iam-state-check`. The fixture marks it `environments: [test]`,
  so the environment-filtered equality test of Story 16.4 holds after this task as it did before: `values-prod.yaml` equals the prod-filtered set, which excludes `kafka-state-check`, and `values-test.yaml` equals the test-filtered set, which now includes it; this story adds the expectation to that test and asserts exactly those grants. Network rules (default deny,
  `values-test.yaml` only): no ingress into the Job pods; egress to the `iam-control` pods on 8081, to the Kafka brokers on 9093 (read of the state topic and of `iam.events.v1`) and to DNS on 53, and nothing else. The Job has no external egress: no `vilna.io/egress=external` label, no object-store rule and no object-store token. The replay runs inside `iam-control`,
  and the Job needs no database or backup access. `iam-control` admits the pods on 8081. Decision Q-8 (decided on 2026-12-12 under the hosting decision, redesigned after review): the drill is owned by the gateway and has no dependency on org S22.3.
- **T16.18.2** Record the result. The Job writes its report as one JSON line on stdout (the `__head` version, the committed version, the versions on the pods, bulk operation id, the anchor freshness `fresh` or `anchor_stale` with the offset and time of the event, the window, the date).
  The platform's log collector (Vector, org strategy 3.8) ships it to the log store; the Vector archive (org strategy 3.8) carries only edge, WAF, gateway-decision, k3s audit and auth audit logs, so the report has no long-lived copy there.
  None is needed: the 2-day test retention is enough, because the durable record is the excerpt that alert-bridge copies into the issue of a failed run (the version gap and the runbook link) and the figures that Task T16.18.3 feeds to the availability record of org S36.44. This Job adds no archive path of its own. The alerts come from the Job status and the metrics.
  The alert `KafkaStateDrillFailed` opens an issue through alert-bridge with the version gap and the runbook link and labels it for a human after the second failure in a row, and `KafkaStateDrillStale` fires when no Job has completed for 9 days (a weekly schedule plus two days; rules in the chart, tested by `chart-rules-test`).
- **T16.18.3** Document the cadence in the drill section of `docs/operations.md`: the weekly run, the replay it performs, where the report lands, and how the numbers feed the availability record of org S36.44.

**Acceptance Criteria:**

- **Given** the weekly schedule, **When** it fires, **Then** the Job resyncs the live test state topic, waits for the bulk operation, finds the `__head` version equal to the committed version within the bounded wait, runs the check, and records the versions, the anchor freshness and the window.
- **Given** a live state topic whose `__head` version still differs from the committed version when the 120-second wait after the bulk operation expires, **When** the Job runs, **Then** it ends 1 with the gap before the `--scheduled` check.
- **Given** a failed drill (an outbox row deleted before the run), **When** it ends, **Then** an issue is opened with the version gap and the runbook link, and **Given** the next run fails too, **Then** the issue is labelled for a human.
- **Given** no completed Job for 9 days (the schedule suspended), **When** the rule runs, **Then** the stale alert fires.
- **Given** the prod values, **When** the chart renders, **Then** no state-check CronJob exists, and the principal `iam-drill` and the Kafka principal `kafka-state-check` exist in test only, with the grants above;
  the prod-filtered equality of the fixture and `values-prod.yaml` still passes, and the test-filtered set of the fixture, now with `kafka-state-check`, equals `values-test.yaml` (this story owns that expectation).
- **Given** the default-deny policy in `api-gateway-test`, **When** a state-check pod calls the Kafka brokers on 9093, `iam-control` on 8081, DNS, **Then** every call is admitted, and **Given** any other egress (public 443 and 587, another port, a private address, a link-local address, PostgreSQL, a pod of another namespace) or a pod without its labels,
  **Then** it is denied (k3d default-deny test beside the denial tests of Story 16.4).
- **Given** the Kafka user of the Job, **When** the fixture test that this story adds beside Story 16.4 runs, **Then** it holds READ on the live state topic, `iam.events.v1` and the group `iam-state-check` only, and a write or a read of any other topic fails.
- **Given** no `iam.security_audit.anchored` event on `iam.events.v1` within the wait after the resync, **When** the Job runs, **Then** it ends 1 with `anchor_stale`, and **Given** a fresh event, **Then** the report records `fresh` and the Job never claims that an anchor was verified.
- **Given** a run, **When** it ends, **Then** the resync was started once, and the report is one JSON line on stdout with no object-store write.

**Gates:** `make.integration_tests` (the script against compose), the shell lint through `lint-repo`, the chart test target, `chart-rules-test`.

**Org dependencies:** S5.4 (drill); nothing else is needed from the org (finding O-21).

**Depends on:** 5.4, 5.6, 16.4, 16.10, 16.14

## Epic 25: Gateway slice of the PostgreSQL 19 cluster spike

Org E25 (issue VilnaCRM-Org/bootstrap-infrastructure#328). Delivered in P0 with the current code; it depends on no Epic 16 story, because org E2 (and so Story 16.8 through S2.4) depends on E25.

### Story 25.3: Session-mode requirement proof and connection sizing

Org story S25.3 (gateway part); 1 day; GW-FR-16, GW-FR-23.

**Tasks:**

- An integration test target that connects with the production pool settings and proves a session advisory lock across statements, a stable `pg_backend_pid()` across statements and the `LISTEN`/`NOTIFY` wake, with no dependency on later stories (it is needed in P0); the org spike runs it against the instance (passes) and against the Pooler (fails). Story 16.8 later adds the leadership guard's message to it.
- A table of the gateway's connections: warm floor 6 plus the lease and `LISTEN` connections per `iam-control` replica, times two replicas, maximum under load from `DATABASE_MAX_CONNECTIONS`; delivered to the org sizing (S25.4).

**Acceptance Criteria:**

- **Given** a direct connection, **When** the test takes a lock and receives a notification, **Then** both work.
- **Given** a transaction-mode pooler, **When** the same test runs, **Then** it fails and names the lost session property (advisory lock, backend pid or notification).

**Gates:** `make.integration_tests`, `make.setup_test_db`.

**Org dependencies:** S25.1.

**Depends on:** none

## Epic 26: Gateway slice of the edge spike

Org E26 (issue VilnaCRM-Org/bootstrap-infrastructure#329). These stories are delivered in P0, before most of Epic 16; they use the current image and depend on no Epic 16 story, because org S16.5 and S16.11 depend on the org edge ADR (S26.5).

### Story 26.1: Gateway backend fixture for the edge matrix

Org story S26.1 (gateway part); 1 day; GW-FR-24.

**Tasks:**

- `tests/k3d/edge-spike/backend.yaml` (unprotected path): a gateway pod of the current image with a self-signed certificate Secret generated by a script, a stub upstream that echoes `X-Forwarded-For`, and a client script that reads the observed address; this story builds the PROXY v2 variant only (`GATEWAY_PROXY_PROTOCOL=true`, a client switch); documented in
  `docs/operations.md`. The header variant (`GATEWAY_CLIENT_ADDRESS_HEADER` and a trusted list, the target of the hosting of 2026-12-12) needs the code of Story 16.5, which is not in P0, so Story 16.5 adds it to this fixture and this story has no pending part. In P0 the org harness proves the header path with a plain echo backend directly behind the edge, which needs no
  gateway code. Story 26.1 stays at 1 day, because the header variant and its effort moved to Story 16.5.
- Record which edge behaviours the PROXY v2 variant can tell apart: header sent, header missing, header with TLVs, TCP health check. The behaviours of the header variant (client-address header overwritten from `CF-Connecting-IP`, forged header replaced, header stripped when `CF-Connecting-IP` is absent) are recorded by Story 16.5.

**Acceptance Criteria:**

- **Given** the PROXY v2 variant behind an edge with TLS passthrough and PROXY v2 (a client switch), **When** a client connects, **Then** the echoed address is the client's, and **Given** the edge without PROXY v2, **Then** the connection is refused and the harness reports the missing header.

**Gates:** the fixture run in k3d, `lint-repo`.

**Org dependencies:** S26.1 harness.

**Depends on:** none

### Story 26.2: Stream heartbeat and idle-timeout figures

Org story S26.2 (gateway part); 1 day; GW-FR-24.

**Tasks:**

- Read from the code and measure on the fixture: the heartbeat of SSE and GraphQL-over-WebSocket streams, the route `idleTimeoutMs`, `EdgeLimits` connection age and idle settings; hand the figures to the edge matrix (the edge idle timeout must exceed the heartbeat, and the heartbeat must stay below the Cloudflare read limit of 100 seconds).
- Run an SSE stream across two heartbeats through the candidate edge on the fixture.

**Acceptance Criteria:**

- **Given** an SSE stream through the candidate edge, **When** two heartbeats pass, **Then** the stream stays connected.
- **Given** an edge idle timeout below the heartbeat, **When** the stream runs, **Then** it drops, which proves the figure that the spike records.
- **Given** the heartbeat of every stream kind, **When** it is read from the code, **Then** each is below 100 seconds, or the story raises the finding with the number.

**Gates:** the fixture run in k3d.

**Org dependencies:** S26.2 harness.

**Depends on:** 26.1

### Story 26.5: Edge ADR answer: the gateway feature list

Org story S26.5 (gateway part); 1 day; GW-FR-24.

**Tasks:**

- Provide the gateway's contribution to the edge ADR from the verified code facts: PROXY v2 and certificate reload already exist, the hardening that Stories 16.5 and 16.6 will add (the trusted client-address header, trusted sources, observability) as planned items with their estimates, the invariant reading for ADR 0033, and the edge requirements (the client-address header
  always overwritten from `CF-Connecting-IP` and the edge admitted only from cloudflared, HTTPS to the gateway with a cert-manager certificate, idle timeout above the heartbeat and the heartbeat below 100 seconds; TLS passthrough with PROXY v2 only as a client switch).
- Open the follow-up of any criterion the chosen edge fails.

**Acceptance Criteria:**

- **Given** the edge ADR of the org plan, **When** it is written, **Then** it cites the verified gateway facts, states that no gateway feature blocks the edge choice, and lists the hardening of Stories 16.5 and 16.6 as planned follow-ups, not prerequisites.
- **Given** a blocking criterion failing for the chosen edge, **When** the ADR is drafted, **Then** the gateway change that would fix it is estimated in this repository's terms.

**Gates:** ADR review (human).

**Org dependencies:** S26.2, S26.3, S26.4.

**Depends on:** 26.2
