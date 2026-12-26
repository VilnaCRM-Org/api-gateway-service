# The gateway in a local cluster

For work on the service itself, the compose stack of [getting-started.md](getting-started.md) is faster. A cluster is for work on the chart, the edge, the rights and the drain. There are two:

| Cluster | From | For |
| --- | --- | --- |
| Disposable | this repository, `make k3d-up` ([k3d.md](k3d.md)) | the tests of the chart; what CI runs |
| Of the organisation | the target `stack-tilt` of bootstrap-infrastructure | the gateway together with the other services, rebuilt on every change |

## The cluster of the organisation

It is prepared in draft pull request 917 of bootstrap-infrastructure and lists this service as switched off. What it needs before it can start the gateway is in [the platform list](platform-requests.md#local-cluster). Its Tiltfile builds the image, installs `deploy/chart` and includes `deploy/Tiltfile`, which only opens the ports that the edge does not publish:

| Port on the laptop | Listener |
| --- | --- |
| 9092 | probes and metrics of `iam-gateway` |
| 8081 | management API of `iam-control` |

`deploy/Tiltfile` stops when the current context is not a k3d cluster, so it never opens a port of test or prod. It also works alone against the disposable cluster:

```bash
KUBECONFIG=target/k3d/kubeconfig tilt up -f deploy/Tiltfile
```

```bash
curl --fail http://127.0.0.1:9092/ping
```

## The local values

`deploy/chart/values-local.yaml` lies on top of `values-test.yaml`. It turns on what the platform does not allow in test yet (both PreSync Jobs and the right on EndpointSlices), and turns off what a laptop does not have (the analysis of a canary and the synthetic load, which read the metrics store). The names of Kafka, PostgreSQL, Valkey and the log store are those of test, so the cluster has to serve them under those names.

A change of the chart alone needs no cluster: `make test-chart` ([helm-chart.md](helm-chart.md#run-the-checks)).
