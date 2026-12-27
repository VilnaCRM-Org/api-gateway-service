# Repository settings of this service

The jobs that api-gateway-service adds to the workflows of the template. [Repository settings](repository-settings.md) lists the template's jobs; the invariant check reads both files, so a service-owned job is listed here and a template sync never changes this file.

None of these jobs is a required check yet: the required checks are protected configuration (`.claude/rust-sdlc.yml` and the branch rules), and adding a check needs the label `approved-config-change`.

## `tests.yml` (Tests)

| Job | Check name | Gate | Required |
| --- | --- | --- | --- |
| `gateway-e2e-tests` | Gateway end-to-end tests | G13 (`make e2e-tests` with the data plane running) | no |
| `federation-e2e-tests` | Federation end-to-end tests | G13 (`make e2e-tests` with `--tags @federation` against the seeded federated stack) | no |

## `load-tests.yml` (Load tests)

| Job | Check name | Gate | Required |
| --- | --- | --- | --- |
| `gateway-smoke-load-tests` | Gateway smoke load tests | G22 (`make smoke-load-tests` with the data plane running and the gateway credentials set) | no |

## `chart-testing.yml` (Chart testing)

| Job | Check name | Gate | Required |
| --- | --- | --- | --- |
| `chart` | Service chart | none (`scripts/ci/test-chart.sh`, the script of `make test-chart`) | no |
| `migrations` | Additive migrations | none (`scripts/ci/check-additive-migrations.sh`, the script of `make check-additive-migrations`) | no |

## `service-ci.yml` (Service CI)

| Job | Check name | Gate | Required |
| --- | --- | --- | --- |
| `release` | release / Release shape | none (the workflow of bootstrap-infrastructure that judges a change of the release record) | no |

## `cluster-tests.yml` (Cluster tests)

| Job | Check name | Gate | Required |
| --- | --- | --- | --- |
| `scripts` | Delivery scripts | none (the Bats files of `make test-delivery-scripts`) | no |
| `cluster` | Chart in a k3d cluster | none (`scripts/ci/k3d-test.sh`, the script of `make k3d-test`; [k3d.md](k3d.md)) | no |

## Workflows that no pull request starts

| Workflow | Job | Runs |
| --- | --- | --- |
| `publish.yml` | `checks`, `release` | on a push to `main`, when `API_GATEWAY_PUBLISH_ENABLED` is `true` ([service-release.md](service-release.md)) |
| `kafka-state-drill.yml` | `drill`, `alert` | on the first day of each quarter ([operations.md](operations.md#the-state-drill)) |
| `kafka-state-drill-watch.yml` | `alert` | every Monday ([operations.md](operations.md#the-state-drill)) |
