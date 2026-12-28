# Documentation

Index of the documents in this directory. The PHP-to-Rust mappings are part of the references: variable names in [`environment.md`](environment.md) and target names in [`make-targets.md`](make-targets.md).

## Start here

| Document | Content |
| --- | --- |
| [Getting started](getting-started.md) | prerequisites, `make doctor`, `make bootstrap`, the first request, native mode, container mode, the development container, stopping and cleaning |
| [The gateway in a local cluster](local-kubernetes.md) | the two local clusters, the Tilt fragment and the local chart values |
| [The cluster tests](k3d.md) | the disposable k3d cluster with the real chart, what its suites show and what is not real in it |
| [Creating a service](new-service.md) | package identity, the example context, `make new-context`, wiring, service-owned Make targets, secrets, variables and labels, the choice of a sync flavour |
| [Troubleshooting](troubleshooting.md) | doctor findings, Docker versions, slow first start, port clashes, stale query metadata, an interrupted Bats run, rate-limited tool installation, builds behind a TLS-intercepting proxy |

## Reference

| Document | Content |
| --- | --- |
| [Environment variables](environment.md) | every variable with default, consumer and PHP name; the placeholder policy of `.env` and `.env.test` |
| [Make targets](make-targets.md) | every target with class, needs and help text; the PHP-to-Rust target table; CI-only steps; where each gate's passing run and negative test are; targets without a Bats test |
| [Request collection](requests.http) | one request for each endpoint, in the plain-text `.http` format |
| [Architecture](architecture.md) | layers, crates and bounded contexts; request flow; error model; statelessness; deployment assumptions; link to the architecture model |
| [Decision records](adr/README.md) | the architecture decision records, in the form context, decision, consequences |
| [Federation for service teams](federation-for-service-teams.md) | what a service exposes to join the merged OpenAPI document and the federated graph, the registration requests in order, the supported Federation v2 subset, the composition error codes and the 422 answer, the keys of a federated field, trusted documents and the performance rules |
| [Extension seams](extension-seams.md) | where Redis, tracing and metrics, authentication and an outbox plug in |
| [Phase-0 spikes](spikes/phase-0.md) | the client capabilities checked before the gateway depends on them: krafka's tail without a consumer group, with pass or fail per capability |

## Operations and project settings

| Document | Content |
| --- | --- |
| [Operations](operations.md) | migrations and rollback, the health-probe runbook, log schema, shutdown sequence, toolchain and tool-version updates, first measurements, scan exceptions |
| [The first deploy](platform.md) | the settings, values, order and decisions of the owner before the first deploy to a cluster |
| [What the platform has to provide](platform-requests.md) | the one list of what this service needs from bootstrap-infrastructure |
| [Load testing](load-testing.md) | profiles, budgets, adding a scenario, the isolated environment |
| [Repository settings](repository-settings.md) | required status checks, merge settings, secrets, variables and labels, code scanning, follow-ups |
| [Repository settings of this service](repository-settings-service.md) | the jobs that this service adds to the template's workflows: the gateway end-to-end and smoke load jobs |

The ordered list of quality gates is in the verification section of [`AGENTS.md`](../AGENTS.md#verification). Contribution rules are in [`CONTRIBUTING.md`](../CONTRIBUTING.md).
