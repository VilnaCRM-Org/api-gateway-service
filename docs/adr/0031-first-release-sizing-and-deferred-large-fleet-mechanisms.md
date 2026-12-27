# 0031. First-release sizing for 1,000 rps and deferred large-fleet mechanisms

Status: accepted for the first release as an estimate. Every figure below is an ESTIMATE, a target or a configured value; none has been measured on VilnaCRM hardware. The measured results are the subject of Story 16.7 (latency, capacity, propagation, bootstrap, memory, Valkey and Loki) and Story 16.8 (broker failover and zombie leader), both of which need an EKS cluster that does not exist yet, an external prerequisite. This record is updated with the measurements, labelled with node type and date, when those runs have happened, and until then no figure here may be quoted as measured.

Amendment proposed: [ADR 0035](0035-one-zone-sizing-behind-the-shared-edge.md) replaces the replicas, CPU and memory below for the VilnaCRM clusters and holds the measurement plan.

Planning decisions: sections 17.3, 17.4, 17.7, 20.2 and 20.6 of `specs/8-iam-scaffolding-and-spikes/architecture.md`, owner decisions D6 (sizing) and D20 (CPU request), and requirements NFR-33, NFR-34, NFR-38 and NFR-39 of its `prd.md`.

Amended on 2026-12-06 by Story 9.5 of issue #27 (owner decisions of 2026-12-04, [ADR 0034](0034-federation-router-composition-and-authorization-of-federated-requests.md)). For the gateway pod, the rows "Gateway CPU" and "Gateway memory" below are superseded:

- CPU: the gateway container has a CPU limit of 2 with `TOKIO_WORKER_THREADS=2` equal to it, and keeps its request of 1; its router sidecar requests 250m and is limited to 1 CPU, with one HTTP worker. The no-CPU-limit rule (NFR-39) no longer applies to the gateway pod; CFS throttling is watched instead (`docs/operations.md`, "Gateway pod sizing"). The HorizontalPodAutoscaler targets 40 % of the pod's 1.25 requested CPU, the same 0.5 CPU per pod as the 50 % of 1 CPU before the sidecar.
- Memory: measured, not estimated, on the compose host (Story 9.4, 2026-12-06, commit `4b45649`): the release gateway held 1.18 GiB steady and peaked at 1.62 GiB while it bootstrapped 1,000,000 users with two global assignments each, against the estimates of 0.75 GB working set at 100,000 users and 1.4 GB at 1,000,000. With its bounded caches (about 0.2 GiB) its need at that size is about 1.85 GiB, so the owner's decision to lower the 2 GiB request and limit to the measured need plus headroom leaves them at 2 GiB for the documented policy size; a lower value needs the owner to record a smaller policy size (the per-user cost is in `docs/operations.md`). The measured snapshot, about 513 MB accounted and 1.17 GiB resident, is above the 12.5 % bound of NFR-38, which is the trigger of the deferred two-tier cache for assignments below. Both are open owner items.

## Context

The decided peak is 1,000 requests per second. The earlier plan sized for a much larger fleet: 3 CPU requested per gateway pod, up to 12 pods, a dedicated pool for parsing GraphQL documents, and mechanisms that matter only with tens or hundreds of pods (upstream subsetting, peer snapshot bootstrap, bootstrap-budget autoscaling, per-zone deployments). Those cost design, code and operating surface that a first release of six pods does not need. The load balancer's target groups are not cross-zone ([ADR 0028](0028-kubernetes-on-eks-nlb-with-tls-in-the-pod.md)), so one pod per zone would empty a zone's target group on any restart: the fleet size is set by zone availability, not by load.

## Decision

The first release is sized for 1,000 rps and nothing larger, and it stays horizontally scalable: a request touches only the memory of its own pod, so capacity grows with pods until upstream concurrency, the bootstrap budget during scale-out, or the load balancer and network interface limits bind.

| Setting | First release | Earlier plan | Basis |
| --- | --- | --- | --- |
| Gateway CPU | request 1, no limit, `TOKIO_WORKER_THREADS=2` | request 3 | ESTIMATE: about 170 rps per pod at peak, a few percent of one worker; a CPU limit causes throttling, so none is set (NFR-39) |
| Gateway memory | request equal to limit, 2 GiB | unchanged | ESTIMATE: working set about 0.75 GB at 100,000 users and about 1.4 GB at 1,000,000; snapshot at most 12.5 % of the request (NFR-38) |
| Replicas | `minReplicas` 6 (2 per zone), `maxReplicas` 9 | maximum 12 | zone availability; scale-up at most 3 pods per 60 s, scale-down 1 pod per 2 minutes with a 600 s window |
| GraphQL parsing | the bounded blocking pool (16 threads) | a dedicated parse pool | ESTIMATE: a document-cache hit adds about 0.08 ms, a miss 0.3 to 1.0 ms at p99; replaced by the parser benchmark of Story 1.6 and test T3 |
| `iam-control` | 1 CPU and 512 MiB request, 2 to 3 pods | unchanged | ESTIMATE: administrative traffic, the relay and a shadow bootstrap every 5 minutes |

The manifests under `deploy/kubernetes/`, deleted on 2026-12-27, carried these values; the chart has its own ([ADR 0035](0035-one-zone-sizing-behind-the-shared-edge.md)). The per-pod gates of NFR-34 stay as designed: at least 5,000 planned requests per second per worker vCPU at 50 % CPU and a saturation knee of at least 8,000 (owner decision D6). If test T2 shows hot-pod latency above NFR-33, owner item D20 raises the CPU request again; that is a configuration change and not a design change.

### Mechanisms deferred, with their triggers

None of these has a story. Each is built when its trigger fires, not before.

| Item | Trigger |
| --- | --- |
| Upstream subsetting; several h2c connections per endpoint | Fleet above about 50 pods, or upstream connection limits near |
| Peer snapshot bootstrap with a collision-resistant set digest | Rollouts or scale-out limited by leader egress |
| Pacing of bulk changes by the number of pods instead of the record-rate cap | Fleet above about 20 pods or bulk changes above about 50 MB |
| Follower fetching (KIP-392) | Leader egress binds |
| Token-memo dilution work | Fleet above about 20 pods or memo hit ratio below 90 % |
| Bootstrap-budget autoscaling cap, per-zone Deployments and HPAs, a KEDA saturation scaler | Fleet above about 20 pods or per-zone skew above 1.2 |
| 200-pod rollout target and emergency rollout mode; linear-scaling proof at 50 pods | Fleet above about 50 pods |
| Strict freshness mode with heartbeats; control-plane liveness ticks | Spike Story 1.3 or test T15 fails ([ADR 0024](0024-freshness-contract.md)) |
| Two-tier cache for assignments | Snapshot above 12.5 % of the pod memory request |
| Separate gateway binary without `sqlx` | Owner decision D16 |
| WAF in front of the load balancer | Owner decision D9 answered yes |
| Reference 5-CPU pod, the 10M-subject memory run, protocol-mix CPU, per-KB slope, hot connections and the Envoy `ext_authz` baseline | Fleet above about 20 pods, or a first-release benchmark miss that needs the comparison |

### What the measurements will replace

| Estimate | Replaced by | Status |
| --- | --- | --- |
| Gateway residence, end-to-end added latency, CPU per request | T1 to T4 (Story 16.7) | pending the EKS runs of Story 16.7 |
| Propagation to every healthy pod, Sync-Fence latency | T6, T7 (Story 16.7), T19 (Story 16.8) | pending the EKS runs of Stories 16.7 and 16.8 |
| Bootstrap to fresh, snapshot memory | T8, T13 (Story 16.7) | pending the EKS runs of Story 16.7 |
| `T_hard` of 15 s and the conditional guarantees G4 and G8 | T14, T15 (Story 16.8) | pending the EKS runs of Story 16.8 |
| Valkey degradation and Loki query durations | T30, T31 (Story 16.7) | pending the EKS runs of Story 16.7 |

The compose-reproducible parts already run in `make ci` (the fault suite of Story 16.3 and the k6 gate of Story 16.6) and are results of the development stack, not of EKS nodes; they are not figures of this table.

## Consequences

The first release carries 6 requested vCPU for the six gateway pods instead of 18, and its design has no code for a fleet it does not run. The cost is that a larger fleet needs the deferred items first, and that every number above can be wrong: the conservative column of the estimates would miss the latency and capacity targets, and if the benchmark lands there the decision rules of the planning bundle apply (profile and optimise the hyper pipeline before release; lower the bulk cap and the scale-up cap if a serving pod's proof ages past its ready bound). The release gate is therefore the measured results, not this record.
