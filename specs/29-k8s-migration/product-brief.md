# Product brief: run api-gateway-service on Kubernetes (issue #29)

## Problem

The gateway is the ingress data plane and the IAM control plane of VilnaCRM. Its deployment was designed for EKS: an NLB in front, three availability zones, a dedicated node pool, 6 to 9 pods, Strimzi, Valkey with Sentinel, Loki and Alloy, plain YAML checked by a Bats suite, an image hand-pushed as `0.1.0`, and SQS inherited from the template. The approved platform strategy (VilnaCRM-Org/bootstrap-infrastructure#311, v1.0 of 2026-12-06) replaces all of it with k3s on two EC2 nodes in one availability zone, an open-source edge doing TLS passthrough, shared Kafka and Valkey, VictoriaLogs, the `vilna-service` library chart, Argo Rollouts, signed images pinned by digest, and promotion through git only. The gateway must move without breaking what makes it a gateway: TLS terminates in the pod, the client address reaches it, revocations propagate within the freshness bound, and a rollout loses no accepted request.

The code is closer to the target than the org plan assumes (PROXY protocol v2 and certificate reload exist) and further from it in places the plan does not mention (the Kafka configuration gate refuses a one-broker cluster in production, the access-decision store is Loki-only, `iam-bootstrap` is not idempotent). `research.md` lists the gaps.

## Users

- Platform maintainers, who promote the gateway through git and need the gateway to behave like every other service chart.
- SRE on call, who need drain, rollout, capacity and alerts that are measured, not estimated.
- Service developers of user-service, notification-service and later services, who register routes through a git-driven Job and expect the client address and the real certificate on `api.<domain>`.
- Security reviewers, who need the ADR 0028 safety properties to survive as tests and the new trust decisions (PROXY header sources, ServiceAccount tokens) to be explicit.

## Goals

1. No AWS dependency in the runtime: no SQS, no `AWS_REGION`, no AWS crate.
2. A thin chart on `vilna-service` with two Rollouts, hooks for migration and bootstrap, and the ADR 0028 invariants as helm-unittest tests with the single-AZ values.
3. Platform YAML and the mesh listener gone; only the gateway's own topics, users, ACLs and policies remain, as values.
4. TLS passthrough with the real client address and certificate reload proven on prod.
5. Route registration and bootstrap from git with a projected ServiceAccount token, no hand-minted credential.
6. Zero lost requests in a rolling restart; capacity measured on test and prod; an absolute p95 budget in the alert rules.
7. The ADR 0028 amendment merged, including a precise reading of "no proxy on the hot path".

## Scope

In: this repository's part of epic E16 (S16.1 to S16.12 plus the gateway findings listed in `research.md`), and the gateway slices of E5 (S5.1 to S5.6), E25 (S25.3) and E26 (S26.1, S26.2, S26.5). Code, chart, tests, workflows, docs, ADRs, the architecture model.

Out: the library chart, the edge, Kafka and Valkey charts, PostgreSQL cluster, Argo CD, publish workflows (all bootstrap-infrastructure); the route files of other services (their repositories); notification-service pull requests (another session owns them); decommissioning legacy AWS (E11, human-only).

## Success criteria

| Id | Measure | Source |
| --- | --- | --- |
| SC-1 | `service check-config` and `service serve` start with an empty AWS environment; `cargo tree` shows no AWS SDK crate (`aws-lc-rs`, the TLS provider, stays) | issue scope 1 |
| SC-2 | `helm unittest` passes with prod values (2 replicas, hostname spread `ScheduleAnyway`, `READINESS_AZ_FLOOR=1`, no node-pool selector) and fails with `minDomains: 3` | issue scope 3, 4 |
| SC-3 | No Strimzi, Valkey, Loki or Alloy manifest and no mesh listener in the repository (grep gate) | exit criterion 4 |
| SC-4 | On prod, `api.<domain>` serves the gateway's own certificate and the access record shows the real client address; a renewed certificate is served without restart | exit criterion 2 |
| SC-5 | A rolling restart under steady load loses 0 accepted requests; the error ratio stays under max(0.5 %, 2 times baseline) | NFR-5 |
| SC-6 | Capacity table for test and prod, requests set from it, p95 budget stored in the chart's alert rules | exit criterion 3 |
| SC-7 | A second `iam-bootstrap` run changes nothing; a ServiceAccount outside the allowed list is refused by the management API | FR-49 |
| SC-8 | ADR 0033 (amendment of 0028) accepted with the measured values | exit criterion 3 |
| SC-9 | Promoted test then prod only through git, with abort, rollback and hold exercised (Stories 16.2 and 16.3; machinery of org E8, S8.8) | exit criterion 1 |

## Constraints that shape the plan

- Repository rules win: execution through make, protected configuration changes only by a maintainer under `approved-config-change`, 100 % coverage, zero surviving mutants, commit titles `type(#issue): subject`.
- No change to the public REST or GraphQL contract unless a story says so and regenerates the snapshots; the health contract (`GET /api/health` is `204`) does not change.
- Valkey: no code change (issue scope); tests and values only.
- Rate limiting stays at the gateway (owner instruction); no in-app limit of other services is touched here.
