# What the platform has to provide

The one list of what this service needs from bootstrap-infrastructure and does not have on its `main`. Read on 2026-12-26. Nothing of this service runs in a cluster before the parts marked "before the first deploy" are there.

`tests/k3d/platform-requests.yaml` and `tests/k3d/edge.yaml` are the exact objects behind the network, right and edge rows. The [cluster tests](k3d.md) run with them on top of the platform's own charts, so they are known to be enough.

## Prepared in a draft

Merging and switching on is enough. The gateway already fits what these drafts say.

| Draft of bootstrap-infrastructure | Gives |
| --- | --- |
| 910 | Tenant `api-gateway` apart from the repository name, port 8080 from the edge and 9092 for the metrics, the way to other services and to the log store (class `logs`; the chart sets its label on `iam-control` only), the listener `api`, the synthetic load, the recording rules, Jobs and monitoring in the project, `api-gateway-access` with every right at the Kubernetes API and the network way for the label `vilna.io/egress-api-server`, and `api-gateway-secrets` with the namespace of the Secrets and the right of each account to read its own. The chart reads them there ([helm-chart.md](helm-chart.md#secrets)) |
| 905 (merged) | The database `gateway` |
| 924 (merged) | A comment with the rendered difference of a chart change (Story 16.3): `service-diff.yml` calls it. `service-rules.yml` waits for a fix: its `cloud_sdk_gate.py` cannot read `tests/Load/pnpm-lock.yaml`, because pnpm 12 writes two YAML documents into it |
| 925 | VictoriaLogs at `victoria-logs.logs.svc:9428`, the collector that writes the archive, and the alerts `LogCollectorDown`, `LogStoreDown` and `LogLinesDropped`. The gateway no longer notices that a decision is not stored ([ADR 0038](adr/0038-victorialogs-as-the-access-log-store.md)), so these alerts have to be on before it serves real users |
| 926 | The verification of a deployed release, through `deployed-verify.yml` |

Kafka, and Valkey with TLS and a user for `rl:*`, are on `main` since draft 902 was merged, switched off.

With `api-gateway-access` the platform writes the Role on EndpointSlices, so `platformGrants.endpointSlices` stays `false` in test and prod.

## Still missing, before the first deploy

| Subject | Exactly |
| --- | --- |
| Way to the log store, in | Draft 925 has the rule, off, and lets both workloads in. Only `iam-control` needs it, so `iam-gateway` has to leave its list. In prod the store is to get a proxy with a login that answers `/select/` only, because the store itself has none and holds the lines of every program. The chart has the values for it, `accessLog.queryUrl` and `accessLog.queryLogin` |
| Collector | Draft 925 with the namespaces of the gateway. `iam-control` finds a decision by the fields `kind`, `namespace` and `container` of the stream and the JSON of the message, so a change of these rules needs a change here. [`tests/k3d/collector.yaml`](k3d.md#what-is-not-real) is the tested copy |
| Order | The store has to run before `iam-control`, which does not become ready without it. The gateway does not need it |
| Database logins | Two and not one: `iam_owner` for the migration, `iam_runtime` for the service, made by `deploy/database/roles.sh`, and `deploy/database/runtime-grants.sql` after the first migration. The change 905 has one login that owns the tables, so the service could rewrite its own audit log. Run the second script before the service gets its first request: until then the default rights of the runtime login cover the audit tables too |
| Database connections | At least 40 for `iam_runtime`: three `iam-control` pods of a rollout hold up to 34, and the Job `iam-bootstrap` comes on top. The change 905 allows 30 |
| Database authority | A ConfigMap `iam-database-ca` with the key `ca.crt`. The chart checks the name of the server (`sslmode=verify-full`). Draft 910 proposes the name `databases-ca`; then set `database.caConfigMap` to it |
| Database namespace | `databases` in both environments: `classes.databases.shared: true` in the tenancy, or the network policy of test points to `databases-test` |
| Kafka and Valkey authorities | The certificates in `authorities` of the tenancy, which is empty. The tenancy then writes the ConfigMaps `kafka-ca` and `valkey-ca` with the key `ca.crt` |
| Kafka declaration | The topics and users of `kafka.topics` and `kafka.users` in `deploy/chart/values.yaml`, and in test the user `iam-state-drill` of `values-test.yaml`. The platform reads them from `vilna-service.kafka` of the library 0.9.0, gives one Secret `kafka-user-<service>` with a key per user, and names the service after the repository. This chart uses 0.8.0, reads one Secret per user with the key `password`, and calls its first workload `iam-gateway`. One side has to move; until then the tenant keeps `kafka: false` |
| Secrets | The eight sealed values in `api-gateway-secrets`, by the owner. The chart needs nothing else for them |
| Restart from Argo CD | A Role `argo-rollouts-restart` with `create` on `pods/eviction` for the controller of the gateway, in its namespace. Without it a restart never starts and the Rollout stays in `Progressing` |
| Release origin | An entry for `api-gateway-service` in `BASELINES` and `MERGERS`, or no release pull request opens |
| Routes | The client is there: `service route-register` ([how it works](operations.md#register-the-routes-of-a-service)). The Job needs `backoffLimit: 0`, or a second pod hides that the gateway did not confirm the routes. In the admission list of the Job `route-register` (S7.7), `images.routes`, the platform still has to set the digest of the released image and the command `[/app/service, route-register]`. Its policy admits only an address with port 8081, but the Service `iam-control` of this chart has port 80, so one side has to change. The Job has to be switched on for each service, and `serviceAccounts` of the chart as well. An administrator creates the upstream of a service and its anonymous routes first. Before the first service is switched on, the gateway needs two rules more, which the platform asks for and which are open here: a reviewed list of path prefixes and hosts for each service, and an upstream that comes from the account. Today a token of the role `route-registrar` may take any free path of any host and may write the upstreams of its own service. Until then the gateway serves no service, or an administrator creates all routes by hand |

## Still missing, later

| Subject | Exactly | Needed for |
| --- | --- | --- |
| Port 8081 of `iam-control` | In `scrapePorts` of the tenant | Its metrics and four of the [alerts](alerts.md) |
| Fields of the archive | The collector should keep `decision_id`, `route_id` and `status` (as in the hot store) and `count` of a line with `audit_event` from `api-gateway[-test]`. The gateway writes them, the collector drops them | Finding a decision by its id after three days, and knowing how many an aggregate stands for |
| Trace id | Nothing yet: the edge line has the ray id of Cloudflare, the line of the gateway its request id as 32 hexadecimal digits. The two do not match | Following one request through both |
| Client address | That Traefik passes `CF-Connecting-IP` on, and only from the tunnel. The chart believes it from the pod network, `10.42.0.0/16`; a cluster with another one needs another value | The public name (Story 16.11) |
| Container metrics | `container_cpu_usage_seconds_total` and `container_memory_working_set_bytes` | Two of the three parts of `IamGatewaySaturation` |
| Dashboard | The entry `{name: iam-gateway, namespace: api-gateway[-test]}` in `services`. Then a copy of `deploy/chart/dashboards/iam-gateway.yaml` in `platform/addons/observability/dashboards`, with `NAMESPACE` replaced as for `service.yaml` ([the gateway dashboard](alerts.md#the-dashboard)) | Story 16.16 |
| Alert delivery | A receiver in Alertmanager. Today an alert reaches nobody | Every alert |
| Promotion | It asks the host for its commit at `/version.json`. This service has no such address | Promotion to prod |
| Verification from outside | Cloudflare answers GitHub runners with 403, and the workflow accepts only the hosts that its site probe lists. The smoke suite asks for two routes that do not exist, so it does not see a broken route or policy; the profile `verify` does, and needs a runner that reaches `iam-control` and the decision port of the test namespace | The automatic check after a release (Story 16.14) |
| Test tokens | The rotation of a test token should also write its SHA-256 digest into `testTraffic.tokens` of this chart, and each service names the accounts of its synthetic tenant ([operations.md](operations.md#test-traffic)). `shadow-api` needs its record and its route at the edge. When `canary.shadow.enabled` of the library chart is on, its route for visitors removes both token headers, so keep it off for this chart: the gateway judges the tokens itself | Stories S37.5, S37.8 and S37.17 of the platform |
| Host for the verification | `verify.vilnacrmtest.com` at the edge and on the route of the gateway, the stub upstream `verify-stub`, and a way to issue the three tokens | The profile `verify` (Story 16.14) |
| Port 9091 | In the tenant, for services that ask the decision API | The first such service |

## Local cluster

For draft 917, in `local/services.yaml`: `build.target: prod`, `needs: [databases, kafka, valkey]` and the log store, `valuesFiles` with `deploy/chart/values-local.yaml`, and the repository name `api-gateway-service` for the image, because the chart accepts no other. The generated passwords have to be the Secrets of [helm-chart.md](helm-chart.md#secrets) in `api-gateway-secrets`, with the Roles of `tests/k3d/platform-requests.yaml`, and the authorities the ConfigMaps there.
