# Product brief: run api-gateway-service on Kubernetes (issue #29)

## Problem

The gateway is the ingress data plane and the IAM control plane of VilnaCRM. Its deployment was designed for EKS: an NLB in front, three availability zones, a dedicated node pool, 6 to 9 pods, Strimzi, Valkey with Sentinel, Loki and Alloy, plain YAML checked by a Bats suite, an image hand-pushed as `0.1.0`, and SQS inherited from the template. The approved platform strategy (VilnaCRM-Org/bootstrap-infrastructure#311, approved on 2026-12-06 and moved to Contabo and Cloudflare on 2026-12-12 in version 1.3) replaces all of it with one k3s cluster on three Contabo servers in one EU site (test and prod as the namespaces `api-gateway-test` and `api-gateway`), Cloudflare Tunnel into an open-source edge, shared Kafka and Valkey, VictoriaLogs, the `vilna-service` library chart, Argo Rollouts, signed images pinned by digest, and promotion through git only. The gateway must move without breaking what makes it a gateway: its own authorisation and rate limiting stay in the pod, the real client address reaches it and cannot be forged, revocations propagate within the freshness bound, and a rollout loses no accepted request.

The code is closer to the target than the org plan assumes (PROXY protocol v2 and certificate reload exist) and further from it in places the plan does not mention (the Kafka configuration gate refuses a one-broker cluster in production, the access-decision store is Loki-only, `iam-bootstrap` is not idempotent). `research.md` lists the gaps.

## Users

- Platform maintainers, who promote the gateway through git and need the gateway to behave like every other service chart.
- SRE on call, who need drain, rollout, capacity and alerts that are measured, not estimated.
- Service developers of user-service, notification-service and later services, who register routes through a git-driven Job and expect the real client address on `api.<domain>`.
- Security reviewers, who need the ADR 0028 safety properties to survive as tests and the new trust decisions (the trusted client-address header, ServiceAccount tokens) to be explicit.

## Goals

1. No AWS dependency in the runtime: no SQS, no `AWS_REGION`, no AWS crate.
2. A thin chart on `vilna-service` with two Rollouts, hooks for migration and bootstrap, and the ADR 0028 invariants as helm-unittest tests with the single-AZ values.
3. Platform YAML and the mesh listener gone; only the gateway's own topics, users, ACLs and policies remain, as values.
4. The real client address through Cloudflare, the tunnel and the edge, with a header that cannot be forged, and origin certificate reload proven on prod.
5. Route registration and bootstrap from git with a projected ServiceAccount token, no hand-minted credential.
6. Zero lost requests in a rolling restart; capacity measured on test and prod; an absolute p95 budget in the alert rules.
7. The ADR 0028 amendment merged, including the amended reading of "no proxy on the hot path" (Cloudflare is a proxy on the hot path).
8. Parity or better against the legacy setup, row by row (the trace table in `implementation-readiness.md`): a three-layer delivery test gate that the legacy setup never had, an archive of access decisions for 365 days and of audit decisions for 400 days, alerts and a dashboard, replicas with an autoscaler decision, and a Kafka state drill after every weekly platform restore drill and every quarter. Three rows stay weaker by the owner's budget decision, narrowed on 2026-12-12, and are recorded, not hidden: the public entry and edge-pod loss, two replicas in one zone and one site, and the Kafka state after the loss of the single EU site.

## Scope

In: this repository's part of epic E16 (S16.1 to S16.18 plus the gateway findings listed in `research.md`), and the gateway slices of E5 (S5.1 to S5.6), E25 (S25.3) and E26 (S26.1, S26.2, S26.5). Code, chart, tests, workflows, docs, ADRs, the architecture model.

Out: the library chart, the edge, Kafka and Valkey charts, PostgreSQL cluster, Argo CD, publish workflows (all bootstrap-infrastructure); the route files of other services (their repositories); notification-service pull requests (another session owns them); decommissioning legacy AWS (E11, human-only).

## Success criteria

| Id    | Measure                                                                                                                                                                                                                                    | Source                      |
| ----- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------- |
| SC-1  | `service check-config` and `service serve` start with an empty AWS environment; `cargo tree` shows no AWS SDK crate (`aws-lc-rs`, the TLS provider, stays)                                                                                 | issue scope 1               |
| SC-2  | `helm unittest` passes with prod values (2 replicas, hostname spread `ScheduleAnyway`, `READINESS_AZ_FLOOR=1`, no node-pool selector) and fails with `minDomains: 3`                                                                       | issue scope 3, 4            |
| SC-3  | No Strimzi, Valkey, Loki or Alloy manifest and no mesh listener in the repository (grep gate)                                                                                                                                              | exit criterion 4            |
| SC-4  | On prod, the access record of a call to `api.<domain>` shows the real client address and a forged `CF-Connecting-IP` or `X-Forwarded-For` does not change it; a renewed origin certificate is served to the edge without restart           | exit criterion 2            |
| SC-5  | A rolling restart under steady load loses 0 accepted requests; the error ratio stays under max(0.5 %, 2 times baseline)                                                                                                                    | NFR-5                       |
| SC-6  | Capacity table for test and prod, requests set from it, p95 budget stored in the chart's alert rules                                                                                                                                       | exit criterion 3            |
| SC-7  | A second `iam-bootstrap` run changes nothing; a ServiceAccount outside the allowed list is refused by the management API                                                                                                                   | FR-49                       |
| SC-8  | ADR 0033 (amendment of 0028) accepted with the measured values                                                                                                                                                                             | exit criterion 3            |
| SC-9  | Promoted test then prod only through git, with abort, rollback and hold exercised (Stories 16.2 and 16.3; machinery of org E8, S8.8)                                                                                                       | exit criterion 1            |
| SC-10 | A seeded fault in each delivery layer stops the release: a red `make ci` publishes no image; a red verify Job aborts the test rollout; a red prod smoke aborts the canary and the previous digest serves; a chart with no verify Job fails | parity decision P-D6        |
| SC-11 | A decision older than the hot window is retrievable from the archive with `scripts/ops/archive-fetch.sh` (365 days access lane, 400 days audit lane), and the API answers 422 for a range outside the hot window                           | parity decision P-D3        |
| SC-12 | Alert rules for replicas, saturation and stale policy state each fire and stay quiet in a rule test; the replica count and the autoscaler decision are recorded from a measurement                                                         | parity decisions P-D4, P-D5 |
| SC-13 | The Kafka policy state is rebuilt from PostgreSQL by a scheduled drill, and the measured times of node, pod and edge-pod loss sit beside the legacy values in the availability record                                                      | parity decision P-D7        |

## Constraints that shape the plan

- Repository rules win: execution through make, protected configuration changes only by a maintainer under `approved-config-change`, 100 % coverage, zero surviving mutants, commit titles `type(#issue): subject`.
- No change to the public REST or GraphQL contract unless a story says so and regenerates the snapshots; the health contract (`GET /api/health` is `204`) does not change.
- Valkey: no code change (issue scope); tests and values only.
- Rate limiting stays at the gateway (owner instruction); no in-app limit of other services is touched here.
