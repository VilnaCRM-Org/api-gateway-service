# Epics: run api-gateway-service on Kubernetes (issue #29)

The story ids are the ids of the org plan (`specs/issue-307-k8s-native-platform/epics.md` in VilnaCRM-Org/bootstrap-infrastructure#311): Epic 16 is org E16 and owns this repository's issue; Epics 5, 25 and 26 hold the gateway slices of org E5, E25 and E26. Each story names its org story, its sizing against the org estimate, the requirements of `prd.md`, the concrete tasks, and the gates by their `make.*` key (new targets of `make/service.mk` are named in prose). `**Depends on:**` lists earlier stories of this bundle only; org dependencies on other repositories are in the `**Org dependencies:**` line. Delivery order follows the org phases, see `architecture.md` "Delivery order and sizing". Story 16.13 is a proposed addition to org E16.

## Epic 5: Gateway slices of the Kafka and Valkey platform contracts

Org E5 (issue VilnaCRM-Org/bootstrap-infrastructure#317) owns the platform; these stories prove the gateway's side of each contract and add no platform code.

### Story 5.1: Valkey ACL user limited to the `rl:` prefix

Org story S5.1; 1 day; GW-FR-21. The gateway writes only keys named `rl:{policy_id}:{key_hash}` (`valkey_rate_limit_store.rs`), so the org ACL prefix fits; the story proves the ACL command set and keeps the issue's rule of no Valkey code change.

**Tasks:**

- Give the compose Valkey an ACL file with the user `rl` (`~rl:*`, no `@dangerous`, the scripting commands) and wire `RATE_LIMIT_STORE_URL` with a username; derive the minimal command list from the integration test, then record it in `docs/operations.md` for the platform's ACL entry.
- Integration test in `iam-infrastructure` against that Valkey: every GCRA script call works; a command on `us:x` is `NOPERM`, counted as a store failure, and the breaker and the conservative local limit take over.
- Configuration test: a URL with user and password parses and neither is echoed in a problem.

**Acceptance Criteria:**

- **Given** a Valkey whose only user is `rl` limited to `~rl:*`, **When** the gateway store evaluates rate policies, **Then** every call succeeds and no command outside the recorded list is used.
- **Given** the same user, **When** a command touches the key `us:probe`, **Then** Valkey answers `NOPERM` and the store reports a failure without a panic or a hang beyond `RATE_LIMIT_STORE_TIMEOUT`.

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

Org story S5.4; 1 day, human-run drill; GW-FR-22. After the cluster is deleted and restored, or restored from a 24-hour snapshot, the gateway state must be rebuilt from PostgreSQL.

**Tasks:**

- `scripts/drill/kafka-restore-check.sh` (unprotected path): waits for the control plane, captures the restored chain head as the anchor task below describes, calls the resync of the runbook "Resync the policy state" (`POST /api/policy-resyncs`), reads the `Location` of the 202 answer and polls `GET /api/bulk-operations/{id}` until `status` is `completed` (exit 1 when it does not complete before the timeout, because chunks commit as later policy versions and the versions can match before the topic is rebuilt), then polls `GET /api/policy-status` until `publishedVersion` equals `committedVersion` and every pod reports that `appliedVersion` within `FRESHNESS_HARD_BOUND`, and exits 1 with the version gap otherwise.
- Anchor preservation in the drill. The chain-verification endpoint takes at most 100 anchors per request (`MAX_ANCHORS` in `verify_security_audit_chain.rs`, checked by `parse_anchors` in `http/security_audit_event/dto.rs`), so the drill sends the held anchors in batches of at most 100 and counts a chain as valid only when every batch returns `valid`; an `anchor` or `anchor_missing` cause in any batch ends the drill with 1. Planned restore: there is no on-demand anchoring operation (only the maintenance pass every `MAINTENANCE_INTERVAL`, default 10 minutes, anchors the head), so after the write freeze the drill waits at least one `MAINTENANCE_INTERVAL` plus a margin and reads the head `seq` of the chain (`recordsChecked` of a `valid` chain verification, since sequence numbers are gap-free from 1, or the first record of `GET /api/security-audit-events` with one record per page, which lists newest first) and exits 1 unless the external audit pipeline holds an anchor at that `seq`, or an anchor after which every later record is an audit-read record (`security_audit.list`, `security_audit.read` or `security_audit.verify`) of the drill's own principal, because every audit read appends a record to the chain; the restore starts only then, which leaves no unanchored window other than the drill's own reads. Unplanned loss: the drill never reports "no gap" on its own observation of the restored chain, because a rewrite that deleted the records after the newest held anchor and reset the head leaves a chain that verifies and shows only the drill's own reads. It reads the restored head and its pipeline anchors before it calls `POST /api/policy-resyncs`, because the resync appends the audit record `policy.resync` (`docs/operations.md` "Resync the policy state", step 2) that would otherwise look like growth, and the resync of the drill runs only after that capture. It compares the restored head, leaving out the audit-read records the drill itself appended (`security_audit.list`, `security_audit.read` or `security_audit.verify` of the drill principal, at or after the drill start), with independent evidence of the pre-loss head. The source that exists today is the anchors of the external audit pipeline (`docs/operations.md` "Database roles" step 5, ADR 0019), which stop at the last anchor and so cannot show growth after it; the `anchored_seq` of the maintenance-pass log line is not evidence (it is logged at debug level, is not outside the operator's control and stops at the last anchor too); no stored record of the head after the last anchor exists today. This story adds one: the evidence template of every planned drill records the head `seq` and hash that the drill read, stored with the external anchors in the pipeline of "Database roles" step 5 (the template names the location), outside the database owner's control, and that record is the only evidence that can extend coverage, and only for a loss inside the freeze of the drill that recorded it; any later write window makes it stale, and coverage is then `unknown`; an anchor never confirms a pre-loss head on its own, because it cannot show growth after it. When the evidence shows records after the newest held anchor that the restored chain lacks, the drill ends 1 with the distinct reason `unanchored_gap` and the `seq` range. When no independent evidence reaches the pre-loss head, the template records coverage as `unknown` and the drill ends 1 with that reason. In both cases the template records an escalation to the security owner for an explicit, signed-off risk decision (a full rewrite inside the range cannot be detected); the drill is closed only with that sign-off. The drill then waits for the next maintenance pass and checks that the fresh `iam.security_audit.anchored` event reaches the pipeline, and the template records the window. Document it in `docs/operations.md`.
- Add the drill and its evidence template to `docs/operations.md`; state that a loss of a snapshot older than the outbox retention (7 days) needs the resync, not the relay; state that events of `iam.events.v1` that consumers had not read when the restore lost them are not republished: the loss of ordinary events is accepted (events are a notification feed and consumers reconcile through the management API), and the evidence template records the window lost. The exception is `iam.security_audit.anchored`: an anchor exists only as an outbox row (`maintenance_store.rs` `anchor`), pruned 7 days after publication, and ADR 0019 says the PostgreSQL chain alone cannot detect a fully recomputed rewrite, so an anchor lost before the external audit pipeline read it is not recoverable from stored data.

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
- A unit test asserts the invariants (only `iam-control` writes `iam.*` topics; gateway principals read the state topic only; nobody but `iam-control` reads `user.events.v1`; no wildcard). The chart test of Story 16.4 asserts that the chart values equal the fixture.

**Acceptance Criteria:**

- **Given** the principal fixture, **When** the unit test runs, **Then** the invariants hold.
- **Given** a fixture with a wildcard resource or a gateway principal that can write, **When** the unit test runs, **Then** it fails.

**Gates:** `make.unit_tests`, `make.tests_with_coverage`.

**Depends on:** 5.3

## Epic 16: Run api-gateway-service on Kubernetes

Org E16 (issue VilnaCRM-Org/api-gateway-service#29, org size 37 engineer-days, this plan 48). The goal is the issue's: thin chart, Rollouts, no SQS, platform YAML out, TLS passthrough with certificate reload and PROXY protocol v2, git-driven route registration and bootstrap, capacity measured, ADR 0028 amended.

### Story 16.1: Remove SQS and `AWS_REGION`, add the single-broker Kafka gate level

Org story S16.1; 4 days (org 2, +2 for the gate level); GW-FR-1, GW-FR-2, GW-FR-3. Also covers GW-NFR-3 (applies to every story that changes Rust code) and GW-NFR-6 (no AWS default). Direct removal (assumption in `research.md`); the gate level is added here because the gateway cannot become ready on a one-broker platform without it.

**Tasks:**

- Delete `crates/shared/infrastructure/src/messaging.rs` with its tests and export, `crates/internal/health-check/infrastructure/src/probe/sqs.rs` with its tests and integration test, the workspace dependencies `aws-config`, `aws-sdk-sqs` and the dev dependency `aws-smithy-mocks`; refresh `Cargo.lock`.
- In `crates/service`: remove the `AWS_*` and `SQS_*` arguments from `cli.rs`, `Config.sqs` and its collector lines and cross-field rules from `config.rs`, `SqsProbe` from `bootstrap.rs` `probes()`; update every test that names SQS (listed in `research.md` 2.2).
- Remove the variables from `.env`, the compose files (LocalStack stays only for `aws-load-tests`; `ensure-deps` stops starting it), the deploy manifests (until Story 16.3 deletes them), `docs/environment.md` (rows and the cross-field sentence), `docs/operations.md`, `README.md`; remove `messageBroker` and its relationships from `workspace.dsl`.
- Maintainer request PC-1: remove the AWS crates from the allow-lists of `architecture.toml` and ban the AWS SDK family (`aws-config`, `aws-sdk-*`, `aws-smithy-*`, `aws-runtime`, `aws-sigv4`, `aws-types`, `aws-credential-types`) in `deny.toml`, keeping `aws-lc-rs` and `aws-lc-sys` (the rustls provider) allowed; the story proves the negative with a throwaway dependency recorded in its evidence.
- Add `ConfigGates::SingleBroker` (domain), parse `single-broker` in `config.rs`, accept it with `APP_ENV=prod`, keep `relaxed` for `dev` and `test` only; the gate accepts replication factor 1 with min ISR 1 and keeps every other rule and the ACL checks; unit tests for each rule; documented in `docs/environment.md`. Draft ADR 0035 as proposed.

**Acceptance Criteria:**

- **Given** an environment with no `AWS_*` and no `SQS_*` variable, **When** `service check-config` and `service serve` run, **Then** the check exits 0, the service becomes ready and `GET /api/health` answers 204.
- **Given** the dependency tree of the `service` binary after PC-1, **When** the architecture gate and the dependency policy run with an AWS SDK crate added, **Then** both fail, and **When** they run on the unchanged TLS stack, **Then** `aws-lc-rs` passes.
- **Given** `KAFKA_CONFIG_GATES=single-broker` and a state topic with replication factor 1, min ISR 1 and every other setting of the state topic, **When** the startup gate runs with `APP_ENV=prod`, **Then** it passes.
- **Given** the same level and a topic with `unclean.leader.election.enable=true` or a missing ACL, **When** the gate runs, **Then** it fails; **Given** the variable unset, **Then** `enforce` applies.

**Gates:** `make.format`, `make.lint_code`, `make.unit_tests`, `make.architecture`, `make.complexity`, `make.tests_with_coverage`, `make.e2e_tests`, `make.mutation_tests_diff`, `make.validate_architecture_model`, `make.docs_check`.

**Org dependencies:** none (template removal tracked by org E12).

**Depends on:** none

### Story 16.2: Adopt the publish, CI and promote workflows

Org story S16.2; 2 days; GW-FR-5. Also covers GW-NFR-5 and the image side of success criterion SC-9 (the chart and promotion side is Story 16.3; the promotion machinery is org E8). Replaces the hand-pushed `0.1.0` tag.

**Tasks:**

- Add `ci.yml`, `publish.yml` and `promote.yml` as thin callers of the reusable workflows of bootstrap-infrastructure at a pinned commit; keep `release.yml` and make `publish.yml` ignore `deploy/chart/release.yaml` and the release commit; prove on a branch that one merge publishes once.
- First task: build the prod image on arm64 (native runner) and fix what fails; confirm that `docker buildx` produces both platforms and that `make.image_scan` passes on both.
- Remove the tag `0.1.0` from every manifest (replaced by `release.yaml` in 16.3); record the image name `ghcr.io/vilnacrm-org/api-gateway-service`.
- Maintainer request PC-7 only if zizmor rejects a thin workflow.
- The chart push, the release pull request, the digest references in the chart and the promotion run need `deploy/chart/`; they are tasks and criteria of Story 16.3, which runs the workflows of this story against the new chart. The reusable publish workflow must succeed without `deploy/chart/` until Story 16.3 adds it.

**Acceptance Criteria:**

- **Given** a push to `main`, **When** `publish.yml` runs, **Then** the image is published once and its digest verifies with both signatures (the chart push and the release pull request are proved in Story 16.3, which creates the chart).
- **Given** a hand-pushed tag, **When** the admission fixture of the org plan runs, **Then** the tag is rejected.
- **Given** the cocogitto release commit on `main`, **When** it lands, **Then** no second publish starts.
- **Given** a published image, **When** its manifest is inspected, **Then** it lists `linux/amd64` and `linux/arm64`.

**Gates:** `make.image_scan`, `lint-repo` (actions lint), `make.validate_invariants`, the workflow runs themselves.

**Org dependencies:** S6.3 (release pull request), S6.1 and S6.2 (publish and signing).

**Depends on:** none

### Story 16.3: Thin chart and the ADR 0028 invariants as tests

Org story S16.3; 3 days; GW-FR-6, GW-FR-7. Also covers the chart and release side of GW-FR-5 and success criterion SC-9, GW-FR-27, GW-NFR-4 and GW-NFR-6. The 28 retired Bats invariants become helm-unittest suites (mapping in `architecture.md`).

**Tasks:**

- Create `deploy/chart/` (`Chart.yaml`, `Chart.lock`, `values.yaml`, `values.schema.json`, `values-local|test|prod.yaml`, `release.yaml`, `templates/`, `tests/`) rendering `iam-gateway` and `iam-control` Rollouts, the Services (public 443 to 8443, decision 9091, internal 9090, peers headless, control 80 to 8081), `iam-fleet` ConfigMap, PDBs, read-only RBAC, ServiceAccounts, and the single-AZ values.
- Overrides the library does not cover (probe path and port, exec preStop, several Service ports, metrics port) are local templates; each is raised as a finding to org S7.2 or S7.3.
- Add the chart targets (`chart-lint`, `chart-test`, `chart-render`) to `make/service.mk`; document them in `docs/make-targets-service.md`.
- Wire the chart into the workflows of Story 16.2: `publish.yml` pushes the chart with the image digest and opens the release pull request that changes only `deploy/chart/release.yaml`; `promote.yml` runs against it (abort, rollback and `hold-prod` paths of org S8.8, evidence filed to org E8).
- Draft ADR 0033 as proposed. Delete `deploy/kubernetes/` once the parity map is complete (the route sample moves to `tests/fixtures/routes/user-service.json` for `features/iam_route_configurations.feature`).
- Maintainer requests PC-2 (tool pins), PC-3 (yamllint and prettier ignore for templates), PC-4 (gates) and PC-5 (delete `deploy-manifests.bats`).

**Acceptance Criteria:**

- **Given** the prod values, **When** the chart is rendered, **Then** 2 replicas, host spread with `ScheduleAnyway` and no `minDomains`, `READINESS_AZ_FLOOR=1`, no node-pool selector or toleration, a CPU request without a CPU limit, memory request equal to the limit and a grace period of at least 120 s are present.
- **Given** a values file with `minDomains: 3`, a CPU limit, a `subPath` on the TLS mount or a pooler database host, **When** the chart tests run, **Then** they fail.
- **Given** the test values, **When** rendered, **Then** the Rollout has 1 replica and the same invariants hold.
- **Given** any values file, **When** rendered, **Then** every pod runs non-root with a read-only root filesystem, all capabilities dropped and `RuntimeDefault` seccomp, no Secret value is rendered, and the default `values.yaml` holds no AWS-specific value.
- **Given** a push to `main` with the chart, **When** `publish.yml` runs, **Then** the chart is pushed signed and pinned by digest, a release pull request changes only `deploy/chart/release.yaml`, and every image reference in the chart is a digest.
- **Given** a merged release pull request, **When** `promote.yml` runs, **Then** the release reaches test and then prod (`deploy/prod`) only through git refs, and the abort, rollback and `hold-prod` paths are exercised on the gateway as pilot.

**Gates:** the chart test and lint targets, `make.docs_check`, `make.validate_invariants`.

**Org dependencies:** S7.11 (library chart published), S7.2, S8.8 (abort, rollback and `hold-prod` paths).

**Depends on:** 16.1, 16.2

### Story 16.4: Platform YAML moved out, mesh listener dropped, access-decision store on VictoriaLogs

Org story S16.4; 6 days (org 3, +3 for the access-decision store); GW-FR-4, GW-FR-8, GW-FR-9. The repository keeps only its own deployment.

**Tasks:**

- Remove `deploy/platform/{strimzi,valkey,loki,alloy}`; express the topics, users, ACLs, transactional id and group of the retired Strimzi files as chart values (`kafka.topics|users|acls`) checked against `tests/fixtures/kafka-principals.json`; hand the `notification-service` principal and topic to its owner in a note (no change to its pull requests); rewrite the "Platform resources" section of `docs/operations.md` and amend ADRs 0029 and 0019 ("amended by"); PC-5 for `deploy-platform.bats`.
- Remove the mesh listener: `GATEWAY_MESH_LISTEN`, port 8444, `Sockets.mesh`, `ProxyRouters.mesh`, the five-address rule (four), the Service and policy entries; keep the `ROLE_SERVICE` caller rule for the management API only; update `docs/environment.md`, `docs/operations.md`, `workspace.dsl`.
- Rename the namespace to `api-gateway` (`IAM_NAMESPACE`, `DEFAULT_GATEWAY_NAMESPACE`, static pod names, RBAC) with tests.
- NetworkPolicy: default deny; ingress 8443 from the `edge` namespace, 9092 and 8081 from `observability`, 9090 of the gateway from `iam-control` and the gateway pods, 8081 of `iam-control` from the gateway pods, 9091 of the gateway from the decision-caller namespaces only (`vilnacrm.io/iam-role: decision-caller`, kept from the current policy), 8081 of `iam-control` from the route-register Job pods of the service namespaces (pod and namespace selector, org section 3.5); egress to Kafka 9093, Valkey, `pg-rw` 5432 (the control plane and the `migrate` and `iam-bootstrap` hook Job pods only, selected by the Job pod labels), the Kubernetes API (the gateway for endpoint discovery and `iam-control` for TokenReview, each its own rule), DNS, VictoriaLogs and the upstream namespaces; helm-unittest for shape and a k3d denial test for behaviour.
- Access-decision store: a one-day spike against the pinned VictoriaLogs (push compatibility, acknowledgement, LogsQL query, readiness endpoint); then `VictoriaLogsAccessLogQuery` behind `AccessLogQuery`, `ACCESS_LOG_STORE`, the readiness probe, integration tests with a VictoriaLogs container; write ADR 0036 with the audit-lane retention decision Q-2 (auto-answered: option 1, the platform retention of 3 days prod and 2 days test; overridable by the product owner, see `architecture.md`), and cap `ACCESS_LOG_QUERY_MAX_RANGE` in the chart values at the store retention (`72h` prod, `48h` test).

**Acceptance Criteria:**

- **Given** the repository, **When** searched for Strimzi, Valkey, Loki, Alloy and mesh manifests and `GATEWAY_MESH_LISTEN`, **Then** nothing is found.
- **Given** the NetworkPolicy and a test pod outside the allowed sources, **When** it connects to 8443, 9090, 9091, 9092 and 8081, **Then** every connection is denied; **Given** an unlisted egress, **Then** it is denied; **Given** a route-register Job pod of a service namespace, **When** it calls 8081 of `iam-control`, **Then** the connection is admitted; **Given** a pod of a decision-caller namespace, **When** it calls 9091 of the gateway, **Then** the connection is admitted and a pod of any other namespace, `iam-control` included (the control plane does not call 9091), is denied; **Given** the NetworkPolicy already installed (the upgrade case), **When** the `migrate` and `iam-bootstrap` hook Jobs run, **Then** they reach PostgreSQL on 5432, and a gateway pod and any other pod except `iam-control` still cannot.
- **Given** the chart values, **When** the topic and ACL checks run, **Then** they equal the retired Strimzi settings and the principal fixture.
- **Given** a VictoriaLogs store, **When** the audit lane is pushed and `GET /api/access-decisions` is read, **Then** the records are returned with the same fields and cursor, and `/api/health` reports the store ready; **Given** the store down, **Then** audit-or-deny refuses audited operations as before.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, `make.architecture`, `make.validate_contract_snapshots`, the chart and k3d targets.

**Org dependencies:** S27.4 (ACL and prefix tests), S7.3, S7.6, S5.1, S9.3 (VictoriaLogs and Vector).

**Depends on:** 16.3

### Story 16.5: PROXY protocol v2 acceptance and trusted sources

Org story S16.5; 6 days (org 5, +1); GW-FR-10, GW-FR-24 (answers). Also covers GW-NFR-4 (address spoofing negative test) and GW-NFR-9. The acceptance exists; the story proves it against the real edge and closes the spoofing gap.

**Tasks:**

- Confirm by tests the header variants: IPv4, IPv6, `LOCAL`, TLVs, truncated, oversized, slow header, a TLS ClientHello without a header, and that the address reaches `X-Forwarded-For` at the upstream, the access record and `rate_key`; settle which access-record field carries the address and add it when missing, checking the contract impact on `GET /api/access-decisions`.
- Add `GATEWAY_PROXY_TRUSTED_CIDRS` (parsed with `std::net`, required non-empty with `GATEWAY_PROXY_PROTOCOL=true` and `APP_ENV=prod`), refusal logged and counted (`proxy_header_refused_total`), configuration tests, `docs/environment.md`.
- Run the edge integration test of org S26.1 with the chosen edge in k3d: header present on a TLSRoute passthrough, absent header refused, edge TCP health check without a header does not mark the gateway down.
- Chart: the variables in prod values (the trusted list is the platform-published pod CIDR of the cluster, k3s default `10.42.0.0/16`, because edge pods have no CIDR of their own); the edge-only ingress rule of Story 16.4 is the primary guard, which is why this story waits for the chart (16.3) and that policy (16.4).
- Send the facts this story adds (trusted sources, refusal metric) to the owner of the org edge ADR (S26.5) as an update; it is not a prerequisite of that ADR.

**Acceptance Criteria:**

- **Given** a PROXY v2 header naming a client address, **When** a request arrives from a trusted peer, **Then** the upstream receives that address in `X-Forwarded-For` and the per-address limit counts it.
- **Given** a connection without the header on the passthrough port, **When** it arrives, **Then** it is closed and counted.
- **Given** a header from a peer outside the trusted list, **When** it arrives, **Then** it is refused and the address is not trusted.
- **Given** the metrics catalogue test, **When** it runs, **Then** the only additions are `proxy_header_refused_total` (this story) and `tls_reload_failures_total` (Story 16.6), and no label carries an address, a subject id or a path.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, `make.validate_contract_snapshots`, `make.validate_configuration`.

**Org dependencies:** S26.5 (edge ADR), S3.1 (edge install).

**Depends on:** 16.1, 16.3, 16.4

### Story 16.6: Certificate mount and reload on renewal

Org story S16.6; 4 days (org 3, +1); GW-FR-11. The reload exists (`ReloadableCertificate`, `watch_files`); the story makes it deployable and observable.

**Tasks:**

- Chart: Certificate (`api.<domain>`, issuer from values), Secret `iam-gateway-tls` mounted at `/etc/service/tls` with no `subPath` (schema and test), `tls.*` values; rotation policy `Always`.
- Metric events for a rejected or unreadable pair (`tls_reload_failures_total`) and an alert; catalogue and `docs/operations.md` updated.
- Tests: unit tests of `check` and `apply` already cover a bad pair; add a test for a pair written non-atomically and one swapped between key and certificate; k3d test with a 1 h Certificate renewed after 5 minutes (cert-manager minimums) shows a new serial on new connections with the pod's start time unchanged.

**Acceptance Criteria:**

- **Given** a renewed certificate, **When** the mounted files change, **Then** new connections receive the new serial with no restart.
- **Given** a malformed or mismatched pair, **When** it is mounted, **Then** the old certificate stays active, one error is logged and `tls_reload_failures_total` increases.
- **Given** a values file that mounts the Secret with `subPath`, **When** the chart tests run, **Then** they fail.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.tests_with_coverage`, `make.mutation_tests_diff`, the chart and k3d targets.

**Org dependencies:** S3.2 (HTTP-01 issuance).

**Depends on:** 16.3

### Story 16.7: ServiceAccount-token route registration

Org story S16.7; 6 days (org 5, +1); GW-FR-13, GW-FR-14. Also covers GW-NFR-4 (foreign ServiceAccount token negative tests). ADR 0034.

**Tasks:**

- Write ADR 0034 first (TokenReview chosen, offline JWKS and shared credentials rejected) and have the security lens review it.
- `KubernetesTokenReviewVerifier` over the existing Kubernetes client; composite verifier that routes by an unverified `iss` peek only; allow-list `SERVICE_ACCOUNT_ALLOWLIST` and audience `SERVICE_ACCOUNT_AUDIENCE`; memo at most 30 s; principal mapping to `ROLE_SERVICE`; 401 and 403 problems that never echo the token.
- `service iam-bootstrap --principal <name>=<system:serviceaccount:ns:name>` (repeatable, idempotent) seeds the principal with the system role `route-registrar`; documented route-file contract and the example for the route Job.
- Chart: ClusterRole with `create` on `tokenreviews` only, binding, egress rule to the API server; the SealedSecret fallback documented and off.
- Tests: stub API server for TokenReview in integration tests; negative cases (wrong audience, unlisted account, expired, unbound token, API server down is 503 and never allows); the `route-register` contract: repeated apply is a no-op that creates no policy version; Gherkin scenario; k3d test with a real projected token.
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

- `service iam-bootstrap`: a repeat run with the same arguments exits 0 and prints `already bootstrapped`; a different admin on an existing administrator stays an error (exit 1); features and tests updated.
- Chart hooks: `migrate` (PreSync) then `iam-bootstrap` (sync wave after it) with `bootstrap.adminUserId`, `bootstrap.iamHost` and the declared principals from values; the Job completes with `iam-control` not yet running (writes use `published` mode and wait for no pod).
- `scripts/ci/check-additive-migrations.sh`: rejects a new `*.up.sql` that drops, renames, truncates or retypes unless it carries `-- additive-ok: <reason>`; run by the chart lint target and by the migration review; bats coverage and `make ci` wiring are PC-4 and PC-5.
- Session-mode guard: the relay leadership refuses leadership with a clear error unless session affinity is established for the whole lease, and two equal `pg_backend_pid()` values do not establish it (a transaction-mode pooler with one idle backend returns the same pid twice, and a pooler behind another host name passes the schema check); the probe sets a session-level marker and holds the advisory lock on the lease connection, checks the pid, the marker and the lock (visible in `pg_locks` under that pid) across separate statements and a transaction boundary, repeats the check at the opening of every relay batch (the existing per-batch lease check of `lease_leadership.rs` `open_batch`, which runs inside the batch transaction before any write and rolls the batch back, with no leader write, when it fails), checks that `pg_stat_activity.client_addr` for `pg_backend_pid()` equals the pod's own IP (downward API `status.podIP`, passed as `POD_IP` in the chart env, always set by the chart and required by `values.schema.json`), which a pooler cannot satisfy because the server then sees the pooler's address, and that `pg_stat_activity.client_port` for that pid is the local port of one of this process's own sockets to the database address (sqlx 0.9.0 does not expose the local port of a connection, so the guard reads `/proc/self/net/tcp` and `/proc/self/net/tcp6` and matches the socket inodes under `/proc/self/fd`), which confirms that the server-side client is a socket of this process, and a same-pod pooler's socket is not; where `/proc` is unavailable the port check is skipped with a warning only with `APP_ENV` `dev` or `test`, and `prod` refuses leadership; when `POD_IP` is unset and `APP_ENV=prod` the guard refuses leadership and logs the reason; only with `APP_ENV` `dev` or `test` (local Compose and CI) is the address check skipped, with a warning log, while the port, pid, marker and lock checks still apply; the integration test of this story sets `POD_IP` to the container address to exercise the check; `POD_IP` is documented in `docs/environment.md`; the guard gives up the lease at the next batch opening when any of them changes; the accepted window is a batch that is already running when the session changes (it ends under the check made at its opening) plus the wait for the next batch, and the relay has no separate renewal timer; chart schema rejects a database host that names a pooler and any extra container in the `iam-control` pod (no `extraContainers` or sidecar value; the chart renders only the container `control`), and a helm-unittest test asserts that the rendered `iam-control` Rollout pod has exactly that container list; `DATABASE_LISTEN_URL` points at the same instance; the session test of Story 25.3 (delivered earlier, in P0) is extended with the guard's message.

**Acceptance Criteria:**

- **Given** a fresh database, **When** the hooks run, **Then** the admin and the declared principals exist, and **When** they run again, **Then** nothing changes and the exit is 0.
- **Given** a pull request adding a migration that drops a column, **When** the additive check runs, **Then** it fails; **Given** the marker with a reason, **Then** it passes with a note.
- **Given** a single-backend transaction-mode pooler between the pod and PostgreSQL, **When** the relay tries to take leadership, **Then** it refuses because the client address the server sees is the pooler's, and logs the reason; **Given** a pooler sidecar added to the `iam-control` pod through values or a template, **When** the chart is rendered or the relay tries to take leadership, **Then** the schema or the container-list test fails, or the guard refuses because the client port is not a socket of this process; **Given** a backend change or a client address that differs from the pod IP after leadership was taken, **When** the next relay batch opens, **Then** the batch does no write and leadership is given up; **Given** `APP_ENV=prod` and `POD_IP` unset, **When** the relay tries to take leadership, **Then** it refuses and logs the reason.

**Gates:** `make.unit_tests`, `make.integration_tests`, `make.e2e_tests`, `make.setup_test_db`, `make.sqlx_prepare`, `make.validate_sqlx_metadata`, `make.tests_with_coverage`, `make.mutation_tests_diff`.

**Org dependencies:** S2.4 (database service and direct connection), S7.5 (PreSync migration Job).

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

- Measure on the test node and on prod with the single-AZ values: requests per CPU, p95 and p99 of `gateway_residence_seconds` by load, memory resident set with the mimalloc settings, connections per pod, the edge hop cost (direct to the ClusterIP versus through the passthrough), node-loss behaviour of two replicas.
- Set `resources` in `values-test.yaml` and `values-prod.yaml`; decide the HPA; check the memory fit against the org budget (0.50 GB for both gateway replicas) and raise any excess to the org plan (R27) with the numbers.
- Store the p95 budget in the PrometheusRule through `alerts.p95BudgetSeconds`.
- Accept ADR 0033 with the measured values; amend 0028, 0029 and 0031 with "amended by"; add the table of new "Protected-change requests" rows to `docs/operations.md`; write the capacity section.

**Acceptance Criteria:**

- **Given** the test node, **When** the load test runs, **Then** requests are set from the measurement and the p95 budget is stored in the alert rules.
- **Given** prod with different capacity, **When** the measurement is repeated before exposure, **Then** the values are adjusted before any user can reach the gateway.
- **Given** ADR 0033, **When** reviewed, **Then** it states the retained invariants, the changed values, the precise reading of "no proxy on the hot path" and the measured cost of the edge hop.
- **Given** the measured resident set of `iam-gateway` and `iam-control`, **When** compared with the org budget (0.50 GB for the whole api-gateway service, both workloads), **Then** the fit or the excess is a recorded decision raised to the org plan (R27, S4.9), memory request equals limit and no CPU limit is set.
- **Given** the rendered chart, **When** the chart tests run, **Then** ServiceMonitors scrape 9092 and 8081 and the PrometheusRule holds the p95 budget, audit pending, certificate reload failure, revocation propagation and Kafka gate failure alerts; **Given** one node stopped on prod, **When** recovery is measured, **Then** the runbook records the recovery time of the two replicas.

**Gates:** `make.smoke_load_tests`, `make.docs_check`, the chart test target, the k6 runs.

**Org dependencies:** none beyond the cluster.

**Depends on:** 16.9

### Story 16.11: TLS passthrough on prod with the real client address

Org story S16.11; 2 days; GW-FR-12.

**Tasks:**

- `scripts/probe/passthrough.sh`: from an external host, completes a TLS handshake to `api.<domain>`, compares the served chain with the Secret's certificate, calls an endpoint, and reads the client address from the access record (or `X-Forwarded-For` at a stub upstream) through the store of Story 16.4.
- Record the result in `docs/operations.md`; when PROXY v2 or reload is missing, record that the P2 entry is blocked and the org edge fallback ADR applies.

**Acceptance Criteria:**

- **Given** prod, **When** a client calls `api.<domain>`, **Then** the chain is the gateway's own and the access record shows the client address.
- **Given** PROXY v2 or certificate reload missing, **When** the check runs, **Then** it fails with the reason and the P2 entry is recorded as blocked.

**Gates:** the probe script run on prod, `make.docs_check`.

**Org dependencies:** S3.7, S3.2, S26.5.

**Depends on:** 16.5, 16.6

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

### Story 16.13: Tilt fragment, local values, documentation and architecture model (proposed)

Proposed addition to org E16 (no org id); 2 days; GW-FR-25, GW-FR-26. Also covers GW-NFR-11. The org layout requires a Tilt fragment; the documents and the model must match the new deployment.

**Tasks:**

- `deploy/Tiltfile` fragment and `values-local.yaml` for the org's k3d, with a self-signed issuer and the PROXY header from the local edge.
- Sync `docs/operations.md` (namespace `api-gateway`, `kubectl` runbooks, chart commands), `docs/environment.md`, `docs/getting-started.md`, `README.md`, `docs/adr/README.md` (ADRs 0033 to 0036), `workspace.dsl` (edge, PostgreSQL, Kafka, Valkey, VictoriaLogs, cert-manager, Argo CD).
- Report any failure of `scripts/check-docs.sh` or `scripts/check-invariants.sh` on the new layout as PC-6.

**Acceptance Criteria:**

- **Given** the org's local cluster, **When** the Tilt fragment runs, **Then** the gateway answers `GET /ping` on the local host.
- **Given** the documents, **When** the documentation gate and the architecture-model gate run, **Then** both pass and no document names a removed command, variable or path.

**Gates:** `make.docs_check`, `make.validate_architecture_model`, `lint-repo`.

**Org dependencies:** E10 (local development).

**Depends on:** 16.3, 16.8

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

- `tests/k3d/edge-spike/backend.yaml` (unprotected path): a gateway pod from the current image with a self-signed certificate Secret generated by a script, `GATEWAY_PROXY_PROTOCOL=true`, a stub upstream that echoes `X-Forwarded-For`, and a client script that reads the observed address; documented in `docs/operations.md`.
- Record which edge behaviours the fixture can tell apart: header sent, header missing, header with TLVs, TCP health check.

**Acceptance Criteria:**

- **Given** the fixture behind a candidate edge with TLS passthrough and PROXY v2 towards the backend, **When** a client connects, **Then** the echoed address is the client's.
- **Given** the edge configured without PROXY v2, **When** a client connects, **Then** the connection is refused and the harness reports the missing header.

**Gates:** the fixture run in k3d, `lint-repo`.

**Org dependencies:** S26.1 harness.

**Depends on:** none

### Story 26.2: Stream heartbeat and idle-timeout figures

Org story S26.2 (gateway part); 1 day; GW-FR-24.

**Tasks:**

- Read from the code and measure on the fixture: the heartbeat of SSE and GraphQL-over-WebSocket streams, the route `idleTimeoutMs`, `EdgeLimits` connection age and idle settings; hand the figures to the edge matrix (the passthrough idle timeout must exceed the heartbeat).
- Run an SSE stream across two heartbeats through the candidate edge on the fixture.

**Acceptance Criteria:**

- **Given** an SSE stream through the candidate edge, **When** two heartbeats pass, **Then** the stream stays connected.
- **Given** an edge idle timeout below the heartbeat, **When** the stream runs, **Then** it drops, which proves the figure that the spike records.

**Gates:** the fixture run in k3d.

**Org dependencies:** S26.2 harness.

**Depends on:** 26.1

### Story 26.5: Edge ADR answer: the gateway feature list

Org story S26.5 (gateway part); 1 day; GW-FR-24.

**Tasks:**

- Provide the gateway's contribution to the edge ADR from the verified code facts: PROXY v2 and certificate reload already exist, the hardening that Stories 16.5 and 16.6 will add (trusted sources, observability) as planned items with their estimates, the invariant reading for ADR 0033, and the edge requirements (header on every connection, idle timeout above the heartbeat, no TLS termination).
- Open the follow-up of any criterion the chosen edge fails.

**Acceptance Criteria:**

- **Given** the edge ADR of the org plan, **When** it is written, **Then** it cites the verified gateway facts, states that no gateway feature blocks the edge choice, and lists the hardening of Stories 16.5 and 16.6 as planned follow-ups, not prerequisites.
- **Given** a blocking criterion failing for the chosen edge, **When** the ADR is drafted, **Then** the gateway change that would fix it is estimated in this repository's terms.

**Gates:** ADR review (human).

**Org dependencies:** S26.2, S26.3, S26.4.

**Depends on:** 26.2
