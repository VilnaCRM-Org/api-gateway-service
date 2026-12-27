# The cluster tests

`make k3d-up` builds a disposable k3d cluster with the real chart, the real image and the platform's own charts: the edge, the tenancy and Argo Rollouts of bootstrap-infrastructure, unchanged. `make k3d-test` then checks what a render cannot show. `.github/workflows/cluster-tests.yml` does the same on every pull request that is ready for review and touches the chart, the image or the tests.

## Run them

You need Docker, k3d, kubectl, Helm, jq, OpenSSL, Python with PyYAML and `make bootstrap`, about 8 GB of free memory, and a checkout of bootstrap-infrastructure. `scripts/ci/install-k3d-tools.sh <directory>` installs the pinned k3d, kubectl and Helm for Linux.

```bash
docker build --target prod --tag api-gateway-service-app:prod .
```

```bash
make k3d-up PLATFORM_DIR=../bootstrap-infrastructure
```

```bash
make k3d-test
```

```bash
make k3d-down
```

`make k3d-test K3D_SUITES="security tls"` runs only the named suites. Keys and passwords are made for each cluster and lie in `target/k3d`, which Git ignores; `make k3d-down` deletes them.

| Suite | Shows |
| --- | --- |
| `install` | The migration Job stops a release that cannot migrate, the bootstrap Job is repeatable, and a new database primary interrupts writes only, and `iam-control` starts and takes a change without Kafka |
| `security` | Which flows the network admits, which account reads which Secret, the Kafka rights, the database rights, the log store, the client address, the ServiceAccount tokens and their roles, and the line for the archive |
| `routes` | The released image [registers the routes of its service](operations.md#register-the-routes-of-a-service) once; a shadow token reaches only the new version, and the QA agents write only as a synthetic account ([test traffic](operations.md#test-traffic)) |
| `verify` | [`deploy/verify/run.sh`](operations.md#verify-a-deployed-release) is green for a healthy release and red for a broken route policy; a stream lives through two heartbeats |
| `tls` | A renewed certificate reaches new connections without a restart, and a broken one leaves the old in force |
| `restart` | With two replicas a rolling restart under load loses no accepted request, and neither does the [loss of a pod](operations.md#the-loss-of-a-pod-under-load) of the gateway or, with two of them, of the edge |
| `drill` | The [state drill](operations.md#the-state-drill): the policy topic is deleted and restored from PostgreSQL. About a quarter of an hour, so only `make k3d-drill` and the quarterly workflow run it |

## What is not real

| In this cluster | On the platform |
| --- | --- |
| `tests/k3d/dependencies.yaml`: one pod each for PostgreSQL, Kafka, Valkey, VictoriaLogs and Vector, with TLS, logins and rights as the chart expects them | CloudNativePG, Strimzi, Valkey with Sentinels, the log chart |
| `scripts/ci/k3d.sh install` applies the waves in their order and stops when a Job fails | Argo CD |
| `tests/k3d/collector.yaml`: the rules of the log collector for container logs, copied from the draft | The log collector of the platform |
| `scripts/ci/k3d.sh` writes the Secrets into `api-gateway-secrets` | Sealed Secrets |
| A pod in the namespace `cloudflared` calls the edge and sets `CF-Connecting-IP` | Cloudflare and its tunnel |
| The admission rules of the platform do not run; `make chart-render` checks the renders against them | They refuse several objects today |

`tests/k3d/platform-requests.yaml` holds what the platform does not grant yet. It is applied on top of the platform's charts, so a right that is missing in that file fails a test: the file is the tested part of [the list for the platform](platform-requests.md).

Times, capacity and the behaviour of three nodes are not measured here. The cluster has one node.
