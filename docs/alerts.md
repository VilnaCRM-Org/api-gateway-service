# Alerts

The alerts that `deploy/chart` defines, and what to do when one fires. Every `runbook_url` points to a heading of this page. The rules are rendered only with [`platformGrants.monitoring`](helm-chart.md#platform-grants).

`critical` needs somebody now. `warning` can wait for working hours. The label `service` names the workload. The thresholds are under `alerts` in `deploy/chart/values.yaml`; those marked provisional wait for a measurement in the cluster.

Not covered by a rule: a failed Kafka configuration gate, which shows as a gateway pod that is not ready, and on `iam-control` as changes that wait in the outbox and the log line `the Kafka topic configuration breaks a rule`, and a failed [state drill](operations.md#the-state-drill) or [verification](operations.md#after-every-release), which open an issue. A drill that never started raises nothing: look for its issue in the first week of a quarter. Alertmanager has no receiver yet, so an alert reaches nobody ([platform list](platform-requests.md#still-missing-later)).

In the commands, `NS` is `api-gateway` in prod and `api-gateway-test` in test.

## IamGatewayReplicasNotReady

**Critical, 5 minutes.** `iam-gateway` or `iam-control` has fewer ready pods than declared. The other pod still serves, but its loss would now be an outage. The rule does not exist where one pod is declared.

When the platform does not report the readiness of pods, the alert counts the pods whose metrics can be read. When it reports nothing at all, the alert fires too: nobody knows whether the service runs.

1. `kubectl -n NS get pods -o wide`, then `kubectl -n NS describe pod` on the pod that is not ready.
2. `Pending`: the namespace or the nodes have no room. Look at the events.
3. Running and not ready: read its log. A gateway without a fresh policy state is not ready on purpose, see [IamPolicyStateStale](#iampolicystatestale). `iam-control` names the missing dependency; see the [health-probe runbook](operations.md#health-probe-runbook).
4. It started with a release: `kubectl argo rollouts -n NS get rollout iam-gateway`. A failed new version does not replace the old one.
5. All pods are ready and the alert stays: the metrics do not arrive. Check the ServiceMonitor targets.

## IamGatewaySaturation

**Warning, 10 minutes.** A gateway pod is close to a limit. The label `resource` says which:

| `resource` | Above | Means |
| --- | --- | --- |
| `cpu` | 80 % of the request | There is no CPU limit. On a busy node the pod is only sure of its request |
| `memory` | 90 % of the limit | The pod is killed at the limit |
| `latency` | 80 % of the p95 budget | [IamGatewayLatencyOverBudget](#iamgatewaylatencyoverbudget) is near |

1. Compare the request rate (`gateway_decisions_total`) with last week. More traffic from one client points to a missing rate limit.
2. Memory: a larger policy state needs more. See [gateway pod sizing](operations.md#gateway-pod-sizing).
3. Raise the size or the number of pods as [Capacity](helm-chart.md#capacity) describes.

## IamGatewayLatencyOverBudget

**Critical, 10 minutes.** The p95 of `gateway_residence_seconds` is above its budget of 5 ms (provisional). This is the time inside the gateway and not that of the upstream.

1. Look at `rate_limit_store_latency_seconds`. A slow store delays every limited request; see [Valkey degraded](operations.md#valkey-degraded).
2. Look for [IamGatewaySaturation](#iamgatewaysaturation) with `resource: cpu`, and for other busy pods on the same node.
3. It started with a release: stop the rollout with `kubectl argo rollouts -n NS abort iam-gateway`.

## IamPolicyStateStale

**Critical, 2 minutes.** Policy changes do not reach the gateways. A gateway whose state is older than `FRESHNESS_HARD_BOUND` answers 503 and does not guess. The label `source` says where it stops:

| `source` | Means |
| --- | --- |
| `freshness` | A gateway pod is stale and refuses requests (`policy_fresh` is 0; its label `reason` says why) |
| `proof-age` | The proof is older than 80 % of the bound. The pod will be stale in seconds |
| `outbox` | A change has waited more than 30 seconds in the database of `iam-control` |

1. `outbox` fires: `iam-control` cannot publish. Look for the leader and for Kafka or database errors in its log.
2. All gateway pods, but not `outbox`: Kafka does not deliver to them. Check the brokers.
3. One pod only: follow [rebootstrap of a fleet or of one pod](operations.md#rebootstrap-of-a-fleet-or-of-one-pod).

Never raise `freshnessHardBound` to silence the alert. A revoked permission would stay valid for longer.

## IamAuditLaneClosed

**Critical, 2 minutes.** The gateway drops audit records and refuses the requests that need one. On the clusters its own queue is full: its writer cannot keep up with the decisions, or its output is blocked. A stopped collector or log store does not raise this alert ([ADR 0038](adr/0038-victorialogs-as-the-access-log-store.md)).

1. Look for [IamGatewaySaturation](#iamgatewaysaturation) and for a node whose disk is full or slow.
2. One pod only: restart it. Its queue is lost, so note the time and `access_log_dropped_total`.

With Loki as the store, the store did not confirm records in time: follow [Loki down](operations.md#loki-down).

## IamRevocationSlow

**Critical, 5 minutes.** The p99 time from a revocation to its effect on every gateway is above 1 second. A revoked session works for that long.

1. Look for [IamPolicyStateStale](#iampolicystatestale) first; it has the same causes.
2. Look for a gateway pod that is alive but slow. The slowest pod decides this time.
3. To cut a user off at once, see [revoke sessions and cut off tokens](operations.md#revoke-sessions-and-cut-off-tokens).

## IamRateLimitStoreDegraded

**Warning, 5 minutes.** Valkey does not answer, so each gateway pod limits on its own. A client gets up to its limit from every pod.

Follow [Valkey degraded](operations.md#valkey-degraded).

## IamCertificateReloadFailed

**Warning, at once; clears after 24 hours without a new failure.** The gateway found a new certificate or key that it cannot use. It keeps the last valid pair, so clients notice nothing until that pair expires.

1. The log line `gateway certificate reload failed, the last valid pair stays in force` names the reason. Each broken state is logged and counted once.
2. `kubectl -n NS get certificate,certificaterequest`. The Secret has to hold `tls.crt` and `tls.key` of one issue.
3. A later line `gateway certificate reloaded` means that it repaired itself, for example after a pair that was written in two steps.

## IamClientAddressRefused

**Warning, 5 minutes.** A peer named a client address that the gateway did not take: the peer is not trusted, or the value is not one plain address. The gateway then limits and counts the request under the address of the peer, so clients share one limit. Only possible while `clientAddress.header` is set.

1. With `LOG_LEVEL=debug` the log line `a client address named by a peer was refused` names the peer and the reason in `refusal`.
2. Check that the edge still passes the header on, and that `clientAddress.trustedCidrs` holds nothing but the edge.

## The dashboard

The platform owns the dashboards. Its general one shows rate, errors and latency of `iam-gateway` once the service is in its list. These panels are what a gateway needs on top. `NS` stands for the namespace.

| Panel | Unit | Query |
| --- | --- | --- |
| Ready pods of each workload | pods | `count by (job) (up{namespace="NS",job=~"iam-(gateway(-canary)?\|control)"} == 1)` |
| Decisions by reason | per second | `sum by (reason) (rate(gateway_decisions_total{namespace="NS"}[5m]))` |
| Time inside the gateway, p95 | seconds | `histogram_quantile(0.95, sum by (le) (rate(gateway_residence_seconds_bucket{namespace="NS"}[5m])))` |
| Age of the freshness proof | seconds | `max by (pod) (policy_proof_age_seconds{namespace="NS"})` |
| Policy version of each pod | version | `max by (pod) (policy_applied_version{namespace="NS"})` |
| Oldest change that waits for Kafka | seconds | `max(outbox_oldest_unpublished_seconds{namespace="NS"})` |
| Revocation until it holds everywhere, p99 | seconds | `histogram_quantile(0.99, sum by (le) (rate(revocation_propagation_seconds_bucket{namespace="NS"}[15m])))` |
| Audit records that wait, and records lost | records | `sum(access_log_audit_pending{namespace="NS"})` and `sum by (lane) (increase(access_log_dropped_total{namespace="NS"}[5m]))` |
| Rate-limit store, p99 | seconds | `histogram_quantile(0.99, sum by (le) (rate(rate_limit_store_latency_seconds_bucket{namespace="NS"}[5m])))` |
| Open streams | streams | `sum by (pod) (streams_open{namespace="NS"})` |
