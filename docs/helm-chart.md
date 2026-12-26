# Helm chart

`deploy/chart` runs this service on the platform clusters. It renders two workloads from one image:

- `iam-gateway`, the data plane (`service gateway`), which the edge reaches;
- `iam-control`, the control plane (`service serve`), which only the cluster reaches.

Most objects come from the library chart `vilna-service` of bootstrap-infrastructure. The library renders one component per release, so this chart calls its templates twice. The values under `vilna-service` describe `iam-gateway`; `api-gateway.controlValues` in `deploy/chart/templates/_helpers.tpl` replaces the keys in which `iam-control` differs. Local templates then patch what the library has no key for: arguments, variables from Secrets, more ports, Secret and ConfigMap volumes and `minReadySeconds`.

| File | Holds |
| --- | --- |
| `deploy/chart/values.yaml` | What both environments share |
| `deploy/chart/values-test.yaml` | `api.vilnacrmtest.com`, namespace `api-gateway-test`, one pod of each workload, one Kafka broker |
| `deploy/chart/values-prod.yaml` | `api.vilnacrm.com`, namespace `api-gateway`, two pods of each workload, three Kafka brokers |
| `deploy/chart/values.schema.json` | The rules of this chart on top of the schema of the library |
| `deploy/chart/vilna-service.digest` | The digest that the library must have in the registry |

The release record `release.yaml` next to them is the placeholder of a service that was never released. Only the release App of the organisation changes it ([service-release.md](service-release.md)). Without the image digest of a release the chart does not render.

## What the chart does not render

The manifests under `deploy/kubernetes/` stay until a maintainer retires them with their protected tests. They are not deployed by this chart, and these parts of them have no counterpart in it:

| Part | Why |
| --- | --- |
| NetworkPolicy, Certificate, Secret, ClusterRole | The platform owns them; the admission rules refuse them in a service chart |
| The federation router sidecar | It needs a second published image. Without it the federated route has no router ([operations.md](operations.md#the-federated-route-and-its-router-sidecar)) |
| The Service of the mesh listener | The listener is gone. Services call each other directly, and the network policies of the platform list each flow |
| The gateway dashboard | The library has no dashboard template yet, and the admission rules know no dashboard kind |

## Invariants

The tests under `deploy/chart/tests/` hold the retained invariants of ADR 0028 with the values for one site:

- two pods in prod and one in test, spread over nodes with `ScheduleAnyway`, no zone rule, no node pool, `READINESS_AZ_FLOOR=1`;
- a CPU request without a limit, and a memory request equal to the limit;
- `service drain` before the stop, and a grace period of at least 120 seconds that also covers the drain, the shutdown, 5 seconds of jitter and 30 seconds for the edge;
- one container in each pod, not root, a read-only file system, no capability, the default seccomp profile, an image by digest;
- Secrets and ConfigMaps mounted as directories, so that a renewed file reaches a running pod. Restart the pods after a rotation of the Kafka or Valkey authority or of a password: the authorities are read when a client is built, the passwords when the pod starts.

## Port and TLS

Cloudflare ends TLS, and the edge behind its tunnel sends plain HTTP to port 8080, as to every service of the platform. So the chart sets `GATEWAY_LISTEN=0.0.0.0:8080` and `GATEWAY_PLAIN_HTTP=true`, and the pod holds no certificate and no private key ([ADR 0040](adr/0040-plain-http-behind-the-platform-edge.md)). Only the network policy of the platform decides who reaches the port: it must admit the edge and nothing else that is not allowed to see a bearer token.

`APP_ENV` is `prod` in both environments, because every other value switches checks of the service off.

## Platform grants

Some objects need a right that the tenancy of the platform does not give to this service yet. They are off, so that a sync does not fail:

| Value | Renders | Without it |
| --- | --- | --- |
| `platformGrants.monitoring` | ServiceMonitor for both workloads, PrometheusRule | No metrics and no [alerts](alerts.md) |
| `platformGrants.endpointSlices` | Role and RoleBinding of `iam-gateway` for the EndpointSlices of its own namespace | The gateway cannot find its peers |
| `migrate.enabled` | The PreSync Job `iam-migrate` | Somebody runs `service migrate` before the sync |
| `bootstrap.enabled` | The PreSync Job `iam-bootstrap`, after the migration | Somebody runs `service iam-bootstrap` |

These rights are never part of the chart, because the admission rules refuse them. The platform has to bind them to the ServiceAccounts:

- `iam-gateway`: `get`, `list` and `watch` on EndpointSlices in the namespace of every upstream;
- `iam-control`: `get` and `list` on pods in its own namespace, for the Sync-Fence;
- `iam-control`: `create` on `tokenreviews`, once `serviceAccounts.enabled` is on;
- both: egress to the Kubernetes API, for pods with the label `vilna.io/egress-api-server`, and to the log store, for pods with the label `vilna.io/egress-logs`. The chart sets both labels.

The [cluster tests](k3d.md) run with exactly these rights. Draft 910 of bootstrap-infrastructure brings most of them, the Role on EndpointSlices included; then `platformGrants.endpointSlices` stays off ([platform list](platform-requests.md)).

## Secrets

The chart names Secrets and never writes one. They must exist in the namespace before the first sync. The platform refuses Secrets there today; see the [open requests](platform-requests.md):

| Secret | Keys | Used by |
| --- | --- | --- |
| `iam-jwt-public-keys` | `jwt-public-keys.pem` | gateway, control, bootstrap |
| `iam-gateway`, `iam-gateway-bootstrap` | `password` | gateway |
| `iam-valkey` | `url` | gateway |
| `iam-control` | `password` | control, bootstrap |
| `iam-control-probe` | `password` | control |
| `iam-control-access-log` | `cursor-key` | control, bootstrap |
| `iam-control-database` | `password` | control, bootstrap |
| `iam-migrate-database` | `password` | migration |

`iam-valkey` holds the whole URL, `<scheme>://<user>:<password>@<host>:<port>`. The platform serves Valkey only over TLS, with the user `api-gateway-service`, and lets this service use database 0 and only keys that begin with `rl:`.

| Environment | Scheme | Host | Port | Sentinel group, as the path |
| --- | --- | --- | --- | --- |
| test | `rediss` | `valkey-0.valkey-test.svc.cluster.local` | 6379 | none |
| prod | `rediss+sentinel` | `valkey-sentinel.valkey.svc.cluster.local` | 26379 | `valkey` |

The certificate authorities are public, so they are ConfigMaps with the key `ca.crt`:

| ConfigMap | Value | Used by | Comes from |
| --- | --- | --- | --- |
| `kafka-ca` | `kafka.caConfigMap` | gateway, control, bootstrap | the platform (draft pull request 902 of bootstrap-infrastructure), once its `authorities.kafka` holds the certificate |
| `valkey-ca` | `valkey.caConfigMap` | gateway | the platform (the same draft), once its `authorities.valkey` holds the certificate |
| `iam-database-ca` | `database.caConfigMap` | control, both Jobs | nobody yet: the platform publishes no authority of the database cluster |

These volumes are not optional: a pod does not start before its ConfigMaps exist.

The chart builds `DATABASE_URL` from the values and the password, so **a database password may hold only letters, digits, `-`, `_`, `.` and `~`**. Any other character would change the URL.

## The first administrator

The bootstrap Job accepts only the administrator that holds the platform role. When another user or service takes over, set `bootstrap` to them in the same change. Otherwise the Job fails and stops every later sync.

## Access log

The store is VictoriaLogs at `victoria-logs.logs.svc:9428`. Each cluster is to have one of its own under this name (the platform [does not install it yet](platform-requests.md)), so test and prod do not share decisions although both run with `APP_ENV=prod`. Give each environment its own `LOKI_TENANT_ID` before two of them ever share one store.

## Database

`database.host` accepts only `pg-rw.databases.svc`. Test and prod are two clusters, and the namespace of the databases has the same name on both. The outbox relay holds a session for its lease, which a replica or a pooler cannot give it. For the same reason `iam-control` cannot get a second container. The migration uses the login that owns the tables, everything else the runtime login ([database roles](operations.md#database-roles)). The platform plans only one login so far; see the [open requests](platform-requests.md).

## Kafka

`kafka.topics` and `kafka.users` declare what the platform must create: topics, users, rights and the quota of the bootstrap user. **The chart does not create them.** The platform will read them from a different place and in a different form; see the [open requests](platform-requests.md). The settings equal those of `deploy/platform/strimzi/`, except for test, which has one broker.

The schema ties the gate level to the replication. `enforce` needs three replicas with two in sync, and prod accepts nothing else. `single-broker` needs one of each and is for test. `relaxed` is refused.

The user `iam-state-drill` may only read. The [state drill](operations.md#the-state-drill) uses it, and no pod of the chart does.

## Client address

A silent stream ends after 90 seconds (`STREAM_IDLE_TIMEOUT`), before Cloudflare ends it after 100. A service that streams through the gateway sends a heartbeat at least every 45 seconds.

The gateway sees the address of the edge pod as its peer. `clientAddress.header` names the header with the real address, and `clientAddress.trustedCidrs` the networks from which it is believed.

**Both are empty.** The owner of the edge has not decided how the address is passed on, and no backend may trust `CF-Connecting-IP` before that. Until then every per-address limit counts all clients of one edge pod together. Each gateway pod takes at most 64 connections from one edge pod, so a single client can use up that number on every pod and lock out all others. The host must not be published before the decision. The schema refuses a header without networks and a network that covers every address.

## Service accounts

`serviceAccounts.principals` lists the Kubernetes service accounts that may call the management API. Each has a name, a namespace, an account and one role, `route-registrar` or `policy-drill`. The list feeds the allow-list of `iam-control` and the arguments of the bootstrap Job, so the two cannot differ. It is off by default.

## Rollout

A new version of `iam-gateway` gets a share of the requests: 25 and 50 percent in prod, 50 percent in test. After each step an analysis compares its errors, latency and restarts with the running version. A synthetic load supplies the requests. It asks for `/`, which the gateway answers with a 404; only a 5xx or a slow answer fails a version.

No route of the edge names `iam-control`, so nothing measures its requests. Its new version gets half of the pods for a minute, and a pod that does not become ready stops the rollout.

## Capacity

The sizes are provisional. They follow the memory measurements in [operations.md](operations.md#memory-and-the-allocator-story-22-of-23) and wait for a measurement in the cluster.

| | Test | Prod |
| --- | --- | --- |
| `iam-gateway` | 1 pod, 100m, 128Mi | 2 pods, 150m, 160Mi |
| `iam-control` | 1 pod, 50m, 96Mi | 2 pods, 50m, 96Mi |
| Memory requests in total | 224Mi | 512Mi |
| The most during a rollout | 512Mi | 992Mi |

`capacity` holds the memory and the CPU that the namespace admits. The render fails when a rollout of both workloads, with the load, could request more. A canary of `iam-gateway` grows to the size of the running version, so its pods count twice. Pods that are still stopping are not counted. While one of them holds memory in prod, a new pod may have to wait for it.

These sizes hold for a small policy. A gateway pod then needs about 37 MiB, up to 64 MiB for analysed GraphQL documents and about 400 bytes for each remembered token, so `tokenMemoCapacity` is lower than the default of the service. A policy with 1,000,000 users needs up to 1.62 GiB in each gateway pod ([gateway pod sizing](operations.md#gateway-pod-sizing)).

There is no HorizontalPodAutoscaler ([ADR 0035](adr/0035-one-zone-sizing-behind-the-shared-edge.md#consequences)). `vilna-service.autoscaling.enabled` adds one for `iam-gateway`, but in prod the memory leaves no room for a third pod. To scale by hand, raise `capacity.memoryRequestsMi` together with the quota of the namespace, then `vilna-service.replicas`, in one pull request.

## Run the checks

`make test-chart` runs what the pull request runs. It needs Docker, Python with PyYAML, Helm and the plugin helm-unittest, in the versions that `.github/workflows/chart-testing.yml` pins.

| Target | Checks |
| --- | --- |
| `make chart-lint` | `helm lint --strict` |
| `make chart-test` | The tests under `deploy/chart/tests/` |
| `make chart-render` | Every render against the admission rules of the platform |
| `make chart-rules-test` | One firing and one quiet case for each alert, and its heading in [alerts.md](alerts.md) |

| Variable | Meaning |
| --- | --- |
| `VILNA_SERVICE_CHART_DIR` | Use this unpacked library and not the published one. Refused in CI |
| `CHART_ADMISSION_CHECKER` | Path of `platform_chart_admission.py` in a checkout of bootstrap-infrastructure. Without it `chart-render` reports that the admission check was skipped; CI refuses that |
| `CHART_OUTPUT_DIR` | Keep the renders here |

To move to a new library version, change the version in `deploy/chart/Chart.yaml`, run `helm dependency update` in a copy of the chart, take over the new `deploy/chart/Chart.lock`, and record the digest of the registry in `deploy/chart/vilna-service.digest`.
