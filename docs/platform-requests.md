# What the platform has to provide

The one list of what this service needs from bootstrap-infrastructure and does not have on its `main`. Read on 2026-12-26. Nothing of this service runs in a cluster before the parts marked "before the first deploy" are there.

`tests/k3d/platform-requests.yaml` and `tests/k3d/edge.yaml` are the exact objects behind the network, right and edge rows. The [cluster tests](k3d.md) run with them on top of the platform's own charts, so they are known to be enough.

## Prepared in a draft

Merging and switching on is enough. The gateway already fits what these drafts say.

| Draft of bootstrap-infrastructure | Gives |
| --- | --- |
| 910 | Tenant `api-gateway` apart from the repository name, port 8080 from the edge and 9092 for the metrics, the way to other services, the listener `api`, the synthetic load, the recording rules, Jobs and monitoring in the project, and `api-gateway-access` with every right at the Kubernetes API and the network way for the label `vilna.io/egress-api-server` |
| 902 | Valkey with TLS and a user for `rl:*`; Kafka and its users |
| 905 | The database `gateway` |
| 924 | A comment with the rendered difference of a chart change (Story 16.3), through `service-diff.yml` |
| 925 | VictoriaLogs at `victoria-logs.logs.svc:9428` and the collector that writes the archive |
| 926 | The verification of a deployed release, through `deployed-verify.yml` |

With `api-gateway-access` the platform writes the Role on EndpointSlices, so `platformGrants.endpointSlices` stays `false` in test and prod.

## Still missing, before the first deploy

| Subject | Exactly |
| --- | --- |
| Way to the log store, out | A NetworkPolicy `egress-logs` in both namespaces of the gateway: pods with `vilna.io/egress-logs: "true"` to TCP 9428 of the pods `app.kubernetes.io/name: victoria-logs` in the namespace `logs`. The chart sets the label on `iam-gateway` and `iam-control` |
| Way to the log store, in | A NetworkPolicy in `logs` that admits the same pods to the store on TCP 9428. Draft 925 admits only the collector and the metrics. The store has no login, so whoever reaches the port may read and write everything in it. Better is a proxy in front (vmauth) that lets `iam-gateway` only to `/insert/loki/` and `iam-control` only to `/select/`; the two URLs of the chart are separate values, so nothing here has to change for it |
| Order | The store has to run before the gateway. Without it `iam-control` does not become ready, and the gateway refuses every request that needs an audit record |
| Database logins | Two and not one: `iam_owner` for the migration, `iam_runtime` for the service, made by `deploy/database/roles.sh`, and `deploy/database/runtime-grants.sql` after the first migration. Draft 905 has one login that owns the tables, so the service could rewrite its own audit log. Run the second script before the service gets its first request: until then the default rights of the runtime login cover the audit tables too |
| Database connections | At least 40 for `iam_runtime`: three `iam-control` pods of a rollout hold up to 34, and the Job `iam-bootstrap` comes on top. Draft 905 allows 30 |
| Database authority | A ConfigMap `iam-database-ca` with the key `ca.crt`. The chart checks the name of the server (`sslmode=verify-full`) |
| Database namespace | `databases` in both environments: `classes.databases.shared: true` in the tenancy, or the network policy of test points to `databases-test` |
| Kafka and Valkey authorities | ConfigMaps `kafka-ca` and `valkey-ca` with the key `ca.crt`, and port 26379 of the Sentinels for prod |
| Kafka declaration | The topics and users of `kafka.topics` and `kafka.users` in `deploy/chart/values.yaml`, and in test the user `iam-state-drill` of `values-test.yaml`. Draft 902 reads them from `vilna-service.kafka` of the library 0.9.0, gives one Secret `kafka-user-<service>` with a key per user, and names the service after the repository. This chart uses 0.8.0, reads one Secret per user with the key `password`, and calls its first workload `iam-gateway`. One side has to move; until then the tenant keeps `kafka: false` |
| Secrets | Eight with passwords and one with public keys ([helm-chart.md](helm-chart.md#secrets)). The namespace has a route, so the platform refuses them there. The owner decides where they live |
| Restart from Argo CD | A Role `argo-rollouts-restart` with `create` on `pods/eviction` for the controller of the gateway, in its namespace. Without it a restart never starts and the Rollout stays in `Progressing` |
| Release origin | An entry for `api-gateway-service` in `BASELINES` and `MERGERS`, or no release pull request opens |

## Still missing, later

| Subject | Exactly | Needed for |
| --- | --- | --- |
| Port 8081 of `iam-control` | In `scrapePorts` of the tenant | Its metrics and four of the [alerts](alerts.md) |
| Fields of the archive | The collector should keep `decision_id`, `route_id` and `status` (as in the hot store) and `count` of a line with `audit_event` from `api-gateway[-test]`. The gateway writes them, the collector drops them | Finding a decision by its id after three days, and knowing how many an aggregate stands for |
| Trace id | Nothing yet: the edge line has the ray id of Cloudflare, the line of the gateway its request id as 32 hexadecimal digits. The two do not match | Following one request through both |
| Client address | The decision on `CF-Connecting-IP`, and that Traefik drops the header from any other source than the tunnel. Then `clientAddress.header` and `trustedCidrs` with the pod network of the edge go into the chart | The public name (Story 16.11) |
| Container metrics | `container_cpu_usage_seconds_total` and `container_memory_working_set_bytes` | Two of the three parts of `IamGatewaySaturation` |
| Dashboard | The entry `{name: iam-gateway, namespace: api-gateway[-test]}` in `services`, and the panels of [the gateway dashboard](alerts.md#the-dashboard) | Story 16.16 |
| Alert delivery | A receiver in Alertmanager. Today an alert reaches nobody | Every alert |
| Promotion | It asks the host for its commit at `/version.json`. This service has no such address | Promotion to prod |
| Verification from outside | Cloudflare answers GitHub runners with 403, and the workflow accepts only the hosts that its site probe lists. The smoke suite asks for two routes that do not exist, so it does not see a broken route or policy; the profile `verify` does, and needs a runner that reaches `iam-control` and the decision port of the test namespace | The automatic check after a release (Story 16.14) |
| Port 9091 | In the tenant, for services that ask the decision API | The first such service |

## Local cluster

For draft 917, in `local/services.yaml`: `build.target: prod`, `needs: [databases, kafka, valkey]` and the log store, `valuesFiles` with `deploy/chart/values-local.yaml`, and the repository name `api-gateway-service` for the image, because the chart accepts no other. The generated passwords and authorities have to be the Secrets and ConfigMaps of [helm-chart.md](helm-chart.md#secrets).
