# The gateway in a local cluster

`deploy/Tiltfile` runs the gateway in a k3d cluster on a laptop, from the same chart as test and prod. It is for work on the chart, the edge and the platform. For work on the service itself, the compose stack of [getting-started.md](getting-started.md) is faster.

**Not run yet.** The fragment has never run in a cluster. It needs the local cluster of the organisation and a file `values-local.yaml` beside the chart values, and neither exists yet. The chart also refuses to render for it: its schema admits only the two hosts of the clusters and wants the image digest of a release. Both need a local variant first.

## Start it

You need Docker, k3d, Helm and Tilt, and access to the library chart on `ghcr.io`. Create the cluster from the repository of the organisation, then run:

```bash
tilt up -f deploy/Tiltfile
```

```bash
curl --fail http://127.0.0.1:9092/ping
```

The Tiltfile stops when the current context is not a k3d cluster, so it cannot deploy to test or prod by mistake. It resolves the library chart in a copy below `target/`, because `deploy/chart` must not hold it.

| Port on the laptop | Listener |
| --- | --- |
| 8080 | public listener of `iam-gateway` |
| 9091 | decision API |
| 9092 | probes and metrics |
| 8081 | management API of `iam-control` |

## What `values-local.yaml` must set

| Value | Local setting | Why |
| --- | --- | --- |
| Replicas of both workloads | 1 | one node |
| `kafka.configGates` | `single-broker` | one broker |
| Host of the route | a name that resolves to the loopback address | no DNS zone |
| `clientAddress` | empty, or the header of the local stand-in for the tunnel with the pod network as `trustedCidrs` | shows the setting without trusting the header anywhere else |
| `serviceAccounts.enabled` | `true` when route registration is tried out | the local cluster can grant the review right |
| Resources | small requests and no CPU limit | a laptop |

The Kafka, PostgreSQL, Valkey and log store of the local cluster belong to the organisation. The chart only names them.

## Check a change of the chart

The chart tests need no cluster: `make test-chart` ([helm-chart.md](helm-chart.md#run-the-checks)).
