# Helm chart

`deploy/chart` runs this service on the platform clusters. It renders two workloads from one image:

- `iam-gateway`, the data plane (`service gateway`), which the edge reaches;
- `iam-control`, the control plane (`service serve`), which only the cluster reaches.

Most objects come from the library chart `vilna-service` of bootstrap-infrastructure. The library renders one component per release, so this chart calls its templates twice. The values under `vilna-service` describe `iam-gateway`; `api-gateway.controlValues` in `deploy/chart/templates/_helpers.tpl` replaces the keys in which `iam-control` differs. Local templates then patch what the library has no key for: arguments, more ports, ConfigMap volumes and `minReadySeconds`.

| File | Holds |
| --- | --- |
| `deploy/chart/values.yaml` | What both environments share |
| `deploy/chart/values-test.yaml` | `api.vilnacrmtest.com`, namespace `api-gateway-test`, one pod of each workload, one Kafka broker |
| `deploy/chart/values-prod.yaml` | `api.vilnacrm.com`, namespace `api-gateway`, two pods of each workload, three Kafka brokers |
| `deploy/chart/values.schema.json` | The rules of this chart on top of the schema of the library |
| `deploy/chart/vilna-service.digest` | The digest that the library must have in the registry |

The release record `release.yaml` next to them is the placeholder of a service that was never released. Only the release App of the organisation changes it ([service-release.md](service-release.md)). Without the image digest of a release the chart does not render.

## What the chart does not render

The chart replaces the manifests for EKS that this repository had until 2026-12-27 (Git history, commit `d17feea`). These parts of them have no counterpart in it:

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
- ConfigMaps mounted as directories, so that a renewed file reaches a running pod, and no Secret, neither mounted nor as a variable. Restart the pods after a rotation of the Kafka or Valkey authority or of a password: the authorities are read when a client is built, the passwords when the pod starts.

## Settings of a revision

The two Rollouts carry their settings as literal variables in the pod template, as the Jobs do. Argo Rollouts keeps the pod template of the old version. So when a rollout is aborted, a pod of the old version that starts again has the settings it was released with. Before, both versions read one ConfigMap, and an old pod could stop with exit status 2 because it did not know a new setting.

The ConfigMaps `iam-gateway` and `iam-control` are still there for the pods of a release from before this change, which read them when they start. No new pod does. In `iam-control`, `SERVICE_ACCOUNT_ROUTES` has only the fields that the first release knows, so such a pod also starts again when the first release after it is aborted. Until the rollout has ended, it refuses a registration of User service that has origins for one operation, and so does every pod of `9efa8b5`; the stored routes stay. Old and new pods share the Service of `iam-control`, and one 403 ends the registration, which aborts the release of User service. So [release User service only while `iam-control` is healthy](platform.md#order). A new setting that an older image cannot read belongs in the pod template only. Once every environment runs a release with this change, the ConfigMaps can go.

Neither the ConfigMaps nor the pod template hold a secret.

## Port and TLS

Cloudflare ends TLS, and the edge behind its tunnel sends plain HTTP to port 8080, as to every service of the platform. So the chart sets `GATEWAY_LISTEN=0.0.0.0:8080` and `GATEWAY_PLAIN_HTTP=true`, and the pod holds no certificate and no private key ([ADR 0040](adr/0040-plain-http-behind-the-platform-edge.md)). Only the network policy of the platform decides who reaches the port: it must admit the edge and nothing else that is not allowed to see a bearer token.

`APP_ENV` is `prod` in both environments, because every other value switches checks of the service off. `deploymentEnvironment` says `test` or `prod` in the field `environment` of every log line.

## Platform grants

Some objects need a right from the tenancy of the platform. The first and the last two rows are on, because the platform admits them now:

| Value | Renders | Without it |
| --- | --- | --- |
| `platformGrants.monitoring` | ServiceMonitor for both workloads, PrometheusRule | No metrics and no [alerts](alerts.md) |
| `platformGrants.endpointSlices` | Role and RoleBinding of `iam-gateway` for the EndpointSlices of its own namespace. Off: the add-on `api-gateway-access` has the Role | The gateway cannot find its peers |
| `migrate.enabled` | The Job `iam-migrate` and its account | Somebody runs `service migrate` before the sync |
| `bootstrap.enabled` | The Job `iam-bootstrap` and its account | Somebody runs `service iam-bootstrap` |

These rights are never part of the chart, because the admission rules refuse them. The platform has to bind them to the ServiceAccounts:

- `iam-gateway`: `get`, `list` and `watch` on EndpointSlices in the namespace of every upstream;
- `iam-control`: `get` and `list` on pods in its own namespace, for the Sync-Fence;
- `iam-control`: `create` on `tokenreviews`, for `serviceAccounts`;
- all four accounts: `get` on their own [Secrets](#secrets), by name, in the namespace `api-gateway-secrets`;
- all pods and Jobs: egress to the Kubernetes API, for the label `vilna.io/egress-api-server`;
- `iam-control`: egress to the log store, for the label `vilna.io/egress-logs`. The chart sets both labels.

The [cluster tests](k3d.md) run with exactly these rights. Draft 910 of bootstrap-infrastructure brings most of them, the Role on EndpointSlices included; then `platformGrants.endpointSlices` stays off ([platform list](platform-requests.md)).

## Secrets

The edge of the platform can read every Secret of a namespace with a route, so there is none in the namespace of the gateway. The Secrets are in a namespace of their own, `secrets.namespace` (`api-gateway-secrets` on both clusters). Each pod reads its own through the Kubernetes API when it starts and keeps the values in memory ([ADR 0041](adr/0041-secrets-through-the-kubernetes-api.md)). The chart names them and never writes one; the owner [seals them in one run](platform.md#seal-all-values-of-an-environment):

| Secret | Keys | Read by |
| --- | --- | --- |
| `iam-gateway`, `iam-gateway-bootstrap` | `password` | `iam-gateway` |
| `iam-valkey` | `url` | `iam-gateway` |
| `iam-control` | `password` | `iam-control`, `iam-bootstrap` |
| `iam-control-probe` | `password` | `iam-control` |
| `iam-control-access-log` | `cursor-key` | `iam-control`, `iam-bootstrap` |
| `iam-control-database` | `password` | `iam-control`, `iam-bootstrap` |
| `iam-migrate-database` | `password` | `iam-migrate` |
| `iam-control-log-store`, prod only | `password` | `iam-control` |

A pod asks again for half a minute when a value cannot be read, and then stops with the exit status 2. So while the Kubernetes API is down no new pod starts, and the running ones go on. **A new password needs a restart of the pods that read it.**

The public keys of the User service are no secret. Set them as `jwt.publicKeys` in the values of each environment, up to three PEM blocks; the schema refuses a private key. Without them the pods wait for the ConfigMap `iam-jwt-public-keys`.

`iam-valkey` holds the whole URL, `<scheme>://<user>:<password>@<host>:<port>`. The platform serves Valkey only over TLS, with the user `api-gateway-service`, and lets this service use database 0 and only keys that begin with `rl:`.

| Environment | Scheme | Host | Port | Sentinel group, as the path |
| --- | --- | --- | --- | --- |
| test | `rediss` | `valkey-0.valkey-test.svc.cluster.local` | 6379 | none |
| prod | `rediss+sentinel` | `valkey-sentinel.valkey.svc.cluster.local` | 26379 | `valkey` |

The certificate authorities are public, so they are ConfigMaps with the key `ca.crt`:

| ConfigMap | Value | Used by | Comes from |
| --- | --- | --- | --- |
| `kafka-ca` | `kafka.caConfigMap` | gateway, control, bootstrap | the tenancy of the platform, once its `authorities.kafka` holds the certificate |
| `valkey-ca` | `valkey.caConfigMap` | gateway | the tenancy of the platform, once its `authorities.valkey` holds the certificate |
| `databases-ca` | `database.caConfigMap` | control, both Jobs | the tenancy of the platform, once its `authorities.databases` holds the certificate |

These volumes are not optional: a pod does not start before its ConfigMaps exist.

`DATABASE_URL` holds the user and no password. The service adds the password itself and encodes it, so it may hold any character.

## Order of a sync

| Wave | Objects |
| --- | --- |
| -3 | The accounts of the two Jobs and the ConfigMap with the public keys |
| -2 | The Job `iam-migrate` |
| -1 | The Job `iam-bootstrap` |
| 0 | Everything else |

The Jobs are Sync hooks and no PreSync hooks, because those run before every wave, so before their accounts exist. A Job that fails stops the sync before a workload changes. Each release gives the Jobs a new name, `iam-migrate-<hash>` and `iam-bootstrap-<hash>`, because Argo CD can take the result of an earlier Job with the same name for the new one ([names of the hook Jobs](https://github.com/VilnaCRM-Org/bootstrap-infrastructure/blob/main/docs/vilna-service-chart.md#names-of-the-hook-jobs)). Find them by the label `app.kubernetes.io/name`. Argo CD deletes a Job that succeeded, and a failed one stays for a day. A new sync of the same release uses the same name, so delete the failed Job first; otherwise Argo CD can judge the new sync by it.

The network of a new pod can come some seconds after its container, so both Jobs try to reach the database for a minute (`DATABASE_WAIT_TIMEOUT`). Only a failed connection and a server that is starting or stopping are tried again. A wrong password or certificate ends the Job at once with its reason.

Every container of the service sets `RES_OPTIONS` to `ndots:3 timeout:1 attempts:3`. The resolver of glibc sends a lost DNS packet again after 5 seconds by default, which is longer than the time limit of a connection to PostgreSQL (2 seconds) or Valkey (1.5 seconds). Short names such as `pg-rw.databases.svc` still go through the search domains.

## The gateway check

In test only, a PostSync Job `iam-gateway-gateway-check-<hash>` signs up, signs in and asks for accounts through `iam-gateway`, after the release is healthy. A failed Job fails the sync, so the release cannot go to prod. It comes from the library chart (`vilna-service.gatewayCheck`, from version 0.15.0), and `api-gateway.workloads` includes it. `values-prod.yaml` does not set it, and the library refuses it outside a `-test` namespace. The platform must list the egress classes `gateway-check` and `mail` for the service before the first release with it. The steps and the way to switch it off are in [gateway-check.md](https://github.com/VilnaCRM-Org/bootstrap-infrastructure/blob/main/docs/gateway-check.md) of the platform.

## The first administrator

`bootstrap.adminUserId` names them. Its default is nobody, and the Job refuses it. Empty, as in test and prod until [the first person has signed up](platform.md#the-first-administrator), the Job names no administrator (`--without-admin`) and does the rest. `bootstrap.iamHost` is empty by default: then the management API has no public name.

The bootstrap Job accepts only the administrator that holds the platform role. When another user or service takes over, set `bootstrap` to them in the same change. Otherwise the Job fails and stops every later sync.

## Access log

The store is VictoriaLogs at `victoria-logs.logs.svc:9428`. Each cluster is to have one of its own under this name (the platform [does not install it yet](platform-requests.md)), so test and prod do not share decisions although both run with `APP_ENV=prod`. Give each environment its own `LOKI_TENANT_ID` before two of them ever share one store.

`iam-gateway` only prints its decisions. The log collector of the platform stores them, and `iam-control` reads them ([ADR 0038](adr/0038-victorialogs-as-the-access-log-store.md)). So the gateway has no way to the store and does not depend on it. `accessLog.queryLogin` names a user and a Secret with the key `password`, for a store behind a proxy with a login. Prod has one: `victoria-logs-gateway.logs.svc:9428` answers only queries, and only for the lines of `iam-gateway` in `api-gateway`. Test reads the store directly.

## Database

`database.host` accepts only `pg-rw.databases.svc`. Test and prod are two clusters, and the namespace of the databases has the same name on both. The outbox relay holds a session for its lease, which a replica or a pooler cannot give it. For the same reason `iam-control` cannot get a second container. The migration uses the login that owns the tables, everything else the runtime login ([database roles](operations.md#database-roles)). The platform plans only one login so far; see the [open requests](platform-requests.md).

## Kafka

`vilna-service.kafka` declares the topics, users, rights and quotas in the form of the library chart. The platform installs this chart a second time, in the namespace `kafka-test` or `kafka`. There it renders only the declaration, the Secret `kafka-user-api-gateway-service` with the sealed password of each user, and the Job that applies them. In the namespace of the service the declaration renders nothing, and the schema refuses a sealed password for it: the pods read theirs from [`api-gateway-secrets`](#secrets).

The number of replicas and of in-sync replicas are defaults of the brokers, so the schema refuses them here. The service checks them when it starts. `kafka.configGates` says how strictly: prod accepts only `enforce`, which needs three replicas with two in sync, and test has `single-broker` ([ADR 0037](adr/0037-single-broker-kafka-gate-level.md)). `relaxed` is refused.

`iam-control-probe` has no right at all: with it the service proves that the broker refuses a user without rights. The schema refuses any right for it, and any fifth user. The [state drill](operations.md#the-state-drill) therefore has its user in the cluster tests only (`tests/k3d/kafka.yaml`).

## Client address

A silent stream ends after 90 seconds (`STREAM_IDLE_TIMEOUT`), before Cloudflare ends it after 100. A service that streams through the gateway sends a heartbeat at least every 45 seconds.

The gateway sees the address of the edge pod as its peer. `clientAddress.header` names the header with the real address, and `clientAddress.trustedCidrs` the networks from which it is believed.

Test and prod believe `CF-Connecting-IP` from the pods of the cluster, `10.42.0.0/16`. The address of an edge pod changes, so the chart cannot name it. The network policies of the platform let the edge and the pods of this namespace reach port 8080, and only the tunnel reach the edge. Whoever gets to the port can choose an address, so a pod of this namespace that was taken over could do that too. [An operator proves it](operations.md#the-address-of-the-client) before the host is published.

Without the header every per-address limit would count all clients of one edge pod together. The schema refuses a header without networks and a network that covers every address.

## Test traffic

`testTraffic` says who may reach a new version and who counts as synthetic ([operations.md](operations.md#test-traffic)). It takes digests and never a token. Switched on, the chart writes the ConfigMap `iam-test-traffic`, and a change of it restarts no pod.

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
