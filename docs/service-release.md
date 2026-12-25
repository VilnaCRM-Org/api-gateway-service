# Service release

How a commit on `main` reaches the clusters. This page covers the image and the chart. The version number, the changelog and the GitHub release belong to `.github/workflows/release.yml` and do not deploy anything.

## The path of a commit

1. `.github/workflows/publish.yml` calls the publish workflow of bootstrap-infrastructure. It builds the image for `linux/amd64` and `linux/arm64`, signs it, packages `deploy/chart` and signs that too. Nothing is pushed when one architecture fails.
2. The organisation's release workflow finds the published commit, checks its signatures and opens a pull request here that changes only the release record of the chart.
3. Merging that pull request deploys to test.
4. The organisation's promotion workflow moves the release to prod when its gates pass.

Steps 2 and 4 run in bootstrap-infrastructure. This repository has no workflow for them and holds no credential for them.

| Workflow here | Does |
| --- | --- |
| `.github/workflows/publish.yml` | Step 1, on a push to `main` |
| `.github/workflows/service-ci.yml` | Refuses a pull request that changes the release record and is not a genuine release |
| `.github/workflows/chart-testing.yml` | Tests the [chart](helm-chart.md) on every pull request |

The workflows of the organisation are called by a full commit SHA with the version in a comment. A branch or a tag could change under us.

## The publishing switch

Publishing is off until the repository variable `API_GATEWAY_PUBLISH_ENABLED` is `true`. Until then the job is skipped.

`main` is only as good as the checks that a pull request must pass, because the publish workflow does not run `make ci` again. That deviates from Story 16.2: the publish workflow of the organisation has no step for it, so those checks must be required on `main` before the switch goes on.

## What an owner must do first

1. Create the GitHub environment `publish`, which admits only `main`, with the secrets `COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD`. Never store them for the repository or the organisation.
2. Set `API_GATEWAY_PUBLISH_ENABLED` to `true`.
3. After the first publish, make the packages of the image and of the chart public. The clusters read them without a credential.
4. Require the checks `release / Release shape` and `Service chart` on `main`.

## Open requests

To bootstrap-infrastructure:

- **Name.** The tenant is `api-gateway`; the repository, the chart and the image are `api-gateway-service`. The draft pull request 910 of bootstrap-infrastructure tells the two apart. Until it is merged, nothing can be deployed.
- **Tenant.** The same draft adds the tenant with port 8080 for the edge, port 8081 for other services, egress to Kafka, Valkey, databases and observability, and the quota `small`. Still missing: the ports 9092 of the gateway and 8081 of `iam-control` in `scrapePorts`, a published certificate authority of the database cluster, the ConfigMaps `kafka-ca` and `valkey-ca` and port 26379 of the Sentinels (draft 902), the way from test to the namespace `databases` (draft 905), and the rights under [platform grants](helm-chart.md#platform-grants).
- **Decision listener.** The chart has a Service `iam-gateway-decision` on port 9091 for services that check their own actions. The platform admits other namespaces only to 8080 (the edge) and 8081, and has no egress class for 9091, so nothing outside the namespace reaches it. That is fine until the first service needs it; then the tenant needs the port.
- **Upstreams.** The network policy lets the gateway reach other services only on port 8080, so every upstream of a route file must listen there.
- **Release origin.** The list `BASELINES` of bootstrap-infrastructure holds only the website and the CRM. Until it and the list `MERGERS` have an entry for `api-gateway-service`, no release pull request can open.
- **Build time.** The arm64 image is built under emulation with a limit of 60 minutes. That was never timed for this service. If it is too slow, the build needs a native arm64 runner.
- **Secrets.** The chart needs nine Secrets in the namespace. The platform refuses every Secret in a namespace with a route of the edge, so nothing can be deployed until the owner decides where they live.
- **Database logins.** The chart uses `iam_runtime` for the service and `iam_owner` for the migration. Draft 905 creates one login, `gateway`, that owns the database, with at most 30 connections and `sslmode=require`. Two logins, a published certificate authority and more connections are needed: three `iam-control` pods of a rollout hold up to 34 (a pool of 10 and the relay lease each, and the `LISTEN` connection of the leader), and the Jobs come on top. The chart keeps `sslmode=verify-full`.
- **Kafka declaration.** With draft 902 the chart of a service declares its topics and users under `vilna-service.kafka`, which needs the library chart 0.9.0 or later. This chart uses 0.8.0 and a map of its own; until it moves, the tenant keeps `kafka: false`. When it moves, it drops `min.insync.replicas` and `unclean.leader.election.enable`, which the broker sets there, and `replicas` of a topic, and gives every user a producer and a consumer rate. Three more points need a change on one of the two sides: the grants of the platform belong to `api-gateway-service`, but `vilna-service.name` of this chart is `iam-gateway`; the platform has one Secret `kafka-user-<service>` with a key per user and passwords of 24 to 128 letters and digits, this chart reads four Secrets with the key `password`; and the platform installs the chart a second time in its Kafka namespace, where this chart would render its workloads.
- **Log store.** The chart sends its access decisions to `vlsingle-logs.observability.svc:9428`. The platform opens the port but installs no VictoriaLogs yet. Without it `iam-control` does not become ready, and the gateway refuses requests that need an audit record.
- **Synthetic load.** The admission rule `vilna-tenancy-load-jobs` expects load pods named after the namespace, `api-gateway-load`. This chart has two workloads and calls them `iam-gateway-load`, so the rule would refuse them, and with them every canary analysis.
- **Edge.** There is no listener for `api.vilnacrm.com` and `api.vilnacrmtest.com`, and the synthetic load does not admit this service.
- **Recording rules.** The canary analysis reads them, and they exist only for listed services.
- **Version commit.** The draft lets the release check accept a version commit that changes `Cargo.toml` and `Cargo.lock`, which ours does. On `main` every later release would be refused.
- **Promotion.** It asks a host for its commit at `/version.json`. This service has no such address.

To the maintainers of this repository:

- `make validate-invariants` wants a `timeout-minutes` in every job. GitHub refuses that key in a job that calls another workflow, so `publish.yml` and `service-ci.yml` are reported until the rule makes an exception for such jobs.
- The chart targets should join `make ci`. That needs a change of protected files and pinned versions of Helm and helm-unittest.
