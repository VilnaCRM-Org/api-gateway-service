# 0035. One-zone sizing of the gateway behind the shared edge

Status: proposed. It is accepted with the measured values of Story 16.10, which need the test cluster; until then every figure below is a budget or a configured value, not a measurement.

Planning decisions: Stories 16.2, 16.3, 16.5, 16.10 and 16.17 of `specs/29-k8s-migration/epics.md`. It amends [ADR 0028](0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md), and for the VilnaCRM clusters the platform part of [ADR 0029](0029-kafka-on-strimzi-and-the-configuration-gates.md) and the sizing of [ADR 0031](0031-first-release-sizing-and-deferred-large-fleet-mechanisms.md). The planning bundle calls this record 0033; that number was taken by the merged OpenAPI document.

## Context

ADR 0028 and ADR 0031 describe EKS: three zones, six to nine gateway pods, a network load balancer and Proxy Protocol. VilnaCRM runs on its own k3s clusters instead. Test is one node and prod is three nodes in one location, and the whole service has 0.50 GB of memory for both workloads in the plan of the organisation. Users reach the cluster through a Cloudflare tunnel and a shared Traefik edge, so there is a proxy in front of the gateway, which ADR 0028 rejected.

## Decision

| Subject | ADR 0028, 0029 and 0031 | This record |
| --- | --- | --- |
| Replicas | 6 to 9, two per zone | 1 in test, 2 in prod |
| Spread | `DoNotSchedule` over three zones | `ScheduleAnyway` over nodes: a node loss must not leave a pod unschedulable |
| `READINESS_AZ_FLOOR` | one ready pod per zone of three | 1: there is one zone |
| CPU | request 1, limit 2 since ADR 0034 | a small request, no limit; `TOKIO_WORKER_THREADS` bounds a pod |
| Memory | request equal to limit, 2 GiB | request equal to limit, inside the 0.50 GB of the service |
| Termination grace | 90 s | at least 120 s |
| In front of the gateway | an NLB, Proxy Protocol v2 | Cloudflare tunnel, then the shared edge; Proxy Protocol stays off |
| TLS | ends in the pod | ends at Cloudflare; the pod serves plain HTTP on 8080 ([ADR 0040](0040-plain-http-behind-the-platform-edge.md)) |
| Idle streams | `STREAM_IDLE_TIMEOUT` alone, 5 min by default | a service sends a heartbeat at least every 45 s; `STREAM_IDLE_TIMEOUT` is 90 s, so the gateway ends a silent stream itself, before Cloudflare does after 100 s |
| Kafka gates | `enforce` everywhere | `enforce` in prod, `single-broker` in test ([ADR 0037](0037-single-broker-kafka-gate-level.md)) |

These invariants stay:

- Every request is authenticated, authorised and rate limited in the gateway. The edge adds nothing to a decision and can take nothing away.
- "No proxy on the hot path" now reads: no proxy decides on the hot path. Cloudflare and the edge carry the request and cost latency, which is measured below.
- The gateway takes the client address from the edge. It believes the header from every address of the pod network, so what keeps other pods away is the network policy, and a pod of the namespace of the gateway that was taken over could choose an address. It reads `CF-Connecting-IP`, and only from a peer inside `GATEWAY_PROXY_TRUSTED_CIDRS`; the owner decided that on 2026-12-26. [A check](../operations.md#the-address-of-the-client) proves it before the public name is given out.
- The edge pools connections, so a limit per peer address would count all users as one. A peer inside `GATEWAY_PROXY_TRUSTED_CIDRS` may open 1024 connections instead of 64. In exchange one client address may have 128 requests in flight behind the edge, and one subject 64. These are fixed values of the program, not settings; the measurements below check them.
- Readiness still depends on policy freshness, liveness still depends on no other system, and the drain still finishes before the pod is stopped.

## Measurement plan

Run off peak in the namespace `api-gateway-test`, and again in prod before any user can reach it. Each figure is recorded with the node type, the date, the image digest and the command.

| Measure | How | What it sets |
| --- | --- | --- |
| Requests per CPU | `average` profile of `gateway-proxy` in steps until CPU use reaches 70 % of a core | the CPU request |
| p95 and p99 of `gateway_residence_seconds` at each step | the metrics store, not the client | `alerts.p95BudgetSeconds` |
| Resident memory of both workloads | an hour at the average load, then a bulk change and a restart | memory request and limit; an excess over 0.50 GB goes to the plan of the organisation with the numbers |
| Connections per pod | the gauge during the same run | the connection limit |
| Cost of the edge | the same scenario to the ClusterIP and through the tunnel | whether the deployed lane needs larger budgets, in a file of its own |
| Heartbeat | one idle SSE and one idle WebSocket stream for five minutes through the tunnel | the heartbeat interval, below 100 s |
| Loss of a node | stop one of the three nodes under load | the recovery time in the runbook and the decision on autoscaling (Story 16.17) |

The steps are in [the runbook](../operations.md#measure-the-capacity-of-a-cluster). The compose figures in `docs/operations.md` are no substitute: the release gateway held 1.18 GiB with 1,000,000 users there, more than twice the budget of the whole service. The memory row is therefore measured first, with the policy size that VilnaCRM expects.

## Consequences

- A prod gateway pod carries half of the traffic, so a rollout and a node loss are felt more than with six pods. The canary and the disruption budget limit both.
- A zone failure is an outage. That is the accepted price of one location.
- Traffic from a node, or from a pod with `hostNetwork`, comes from an address inside the pod network, and the network policy does not filter it. If that network is trusted, such a source can forge a client address. It needs root on the node, which also gives it the secrets of the pods there, so the risk is accepted and not handled in code.
- There is no HorizontalPodAutoscaler in prod. A third pod of 160 MiB fits a quiet namespace and not a rollout: that needs 1280 MiB, and the namespace has 1024. The switch and its budget test are in the chart, so a larger quota and `vilna-service.autoscaling.enabled` are enough.
- If the measured memory exceeds the budget, an owner decides between a larger budget and a smaller documented policy size. No value is lowered to fit.
- The manifests under `deploy/kubernetes/` and `deploy/platform/` described EKS and were deleted on 2026-12-27; the chart under `deploy/chart/` is what runs.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Keep six pods | rejected | three times the memory of the plan for no more zones |
| `DoNotSchedule` over three nodes | rejected | with one node down a replacement pod could stay pending |
| A load balancer of its own, without the edge | rejected | the clusters have one way in, and certificates, tunnel and firewall are managed there |
| Trust `X-Forwarded-For` | rejected | a caller can put its own entries there; Cloudflare always sets `CF-Connecting-IP` itself |
