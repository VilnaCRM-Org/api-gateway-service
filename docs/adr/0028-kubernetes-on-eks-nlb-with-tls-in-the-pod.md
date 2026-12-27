# 0028. Kubernetes on EKS: NLB with TLS in the pod, probes, AZ-aware readiness, zone-aware routing

Status: accepted.

Amendment proposed: [ADR 0035](0035-one-zone-sizing-behind-the-shared-edge.md) changes the entry point, the replicas, the spread, the resources and the grace period for the VilnaCRM clusters. [ADR 0040](0040-plain-http-behind-the-platform-edge.md) lets Cloudflare end TLS for these clusters instead of the pod. This record stays in force until those are accepted.

Planning decisions: sections 17.1 to 17.10 of `specs/8-iam-scaffolding-and-spikes/architecture.md` and requirements FR-88 and NFR-39 of its `prd.md`. Story 15.3 ships the manifests; this record is added with it.

## Context

The gateway is the ingress data plane of VilnaCRM, so its Deployment encodes decisions that a silent edit could undo: a CPU limit would throttle the workers and multiply tail latency, a memory limit below the request would allow overcommit, a missing preStop hook would turn every rollout into dropped connections, and a readiness probe that ignores policy freshness would keep a stale pod in the load balancer. No renderer (`kustomize`, `kubectl`, `yq`) is pinned in `make/tool-versions.mk`, which is protected configuration, so pinning one would be a second protected change.

## Decision

- The reference manifests, deleted on 2026-12-27 because no cluster ran them (Git history, commit `d17feea`), were plain, already-rendered YAML, one resource kind per file, with no Kustomize overlay. An environment-specific variant is a copy that the platform team reviews, not an overlay.
- The public Service `iam-gateway` is a `LoadBalancer` that the AWS Load Balancer Controller turns into an NLB with IP targets. TLS ends in the pod, so the listener is plain TCP and Proxy Protocol v2 carries the client address. Cross-zone load balancing is off, the health check requests `/internal/ready` on the probe port 9092 every 5 seconds, and the deregistration delay is 120 seconds, longer than the 90 seconds the pod needs to drain.
- The gateway requests 1 CPU with no CPU limit and 2 GiB of memory with the request equal to the limit, and runs two Tokio worker threads. The fleet label `app.kubernetes.io/part-of=iam-gateway` is on the Deployment and its pods, because Sync-Fence lists pods by it.
- The startup, readiness and liveness probes use port 9092 with the settings of section 17.5. The liveness probe never depends on Kafka, PostgreSQL, upstreams, Valkey or Loki.
- Shutdown is the preStop `exec` of `service drain` followed by SIGTERM, inside `terminationGracePeriodSeconds` 90. An `httpGet` hook would come from the node, which the loopback rule of `/internal/drain` refuses, and the distroless image has no `sleep`.
- Pods spread across zones (maxSkew 1, `DoNotSchedule`, three domains) and hosts, the rolling update keeps `maxUnavailable` at 0 with `maxSurge` 3, one pod per zone, and `minReadySeconds` is 15. The HPA keeps 6 to 9 pods at 50% CPU (40% of the pod's CPU requests since the router sidecar of Story 9.5 of issue #27, the same 0.5 CPU per pod), and the PodDisruptionBudgets allow one gateway pod to be down and keep one control-plane pod up.
- Network policy denies everything and then allows each flow of section 16.8. Role-based access is read-only: the gateway watches EndpointSlices in the upstream namespaces and in namespace `iam`, and the control plane lists pods in namespace `iam`.
- Secrets are referenced and mounted as files, never committed. In the old manifests both Deployments read `FRESHNESS_HARD_BOUND` from one key of the ConfigMap `iam-fleet`; the chart gives both workloads the one value `freshnessHardBound`.
- The tests of the chart under `deploy/chart/tests/` check the invariants that still hold ([helm-chart.md](../helm-chart.md#invariants)). The Bats suite of the old manifests went with them.

## Consequences

- A change to the address of a probe, the memory, the absence of a CPU limit or the drain hook fails the tests of the chart until they are changed with it. The platform owns the network rules, so no test of the chart covers them; the cluster tests check the main flows (`tests/k3d/security.bats`).
- The manifests were a reference: the namespaces of the upstreams, the NLB subnet CIDRs, the image tag, the node pool labels and the Secret names were values that each environment replaced in its own reviewed copy.
- Without a renderer, a value shared by several files (the namespace, the fleet label) was repeated, and the Bats suite kept the copies equal. In the chart the namespace is that of the release, and the fleet label is written out in `deploy/chart/templates/_config.tpl`.
- The platform resources (Kafka, Valkey, Loki, Alloy) follow in Story 15.4.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Kustomize overlays | rejected | the renderer would have to be pinned in protected configuration |
| An ALB or an ingress controller in front of the gateway | rejected | it would sit on the hot path, and the route table is IAM state, not cluster configuration |
| A CPU limit on the gateway | rejected | CFS throttling multiplies tail latency, and NFR-39 requires zero throttled periods |
| An `httpGet` or `sleep` preStop hook | rejected | the loopback rule refuses the node as a caller, and the image cannot signal the process from a shell |
| DNS-based upstream discovery | rejected | headless DNS carries no zone, so about two thirds of calls would cross zones with three zones |
