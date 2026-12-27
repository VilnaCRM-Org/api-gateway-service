[![SWUbanner](https://raw.githubusercontent.com/vshymanskyy/StandWithUkraine/main/banner2-direct.svg)](https://supportukrainenow.org/)

# VilnaCRM API Gateway

[![Quality](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/quality.yml/badge.svg)](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/quality.yml)
[![Tests](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/tests.yml/badge.svg)](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/tests.yml)
[![Contracts](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/contracts.yml/badge.svg)](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/contracts.yml)
[![Security](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/security.yml/badge.svg)](https://github.com/VilnaCRM-Org/api-gateway-service/actions/workflows/security.yml)
[![codecov](https://codecov.io/gh/VilnaCRM-Org/api-gateway-service/graph/badge.svg)](https://codecov.io/gh/VilnaCRM-Org/api-gateway-service)
[![Latest release](https://img.shields.io/github/v/release/VilnaCRM-Org/api-gateway-service)](https://github.com/VilnaCRM-Org/api-gateway-service/releases/latest)
[![License](https://img.shields.io/github/license/VilnaCRM-Org/api-gateway-service)](LICENSE)

The VilnaCRM API gateway with built-in identity and access management (IAM): it authenticates, authorizes and proxies every request to the upstream services.

## Baseline

- Rust 1.100.1, pinned in `rust-toolchain.toml`, in a workspace with domain, application and infrastructure crates per bounded context
- REST and GraphQL endpoints with generated OpenAPI and GraphQL contract snapshots under `.github/`
- PostgreSQL with migrations and compile-time checked queries
- An architecture gate (`make architecture`) that keeps domain crates free of frameworks
- Unit, integration, end-to-end, mutation and load tests
- A Make command surface that runs natively or in containers
- Workflows for quality, tests, contracts, change control, security, releases and template updates

## Supported host platforms

| Platform | Status |
| --- | --- |
| Linux x86_64 | Verified in CI |
| Linux aarch64 | Supported through `RUN_IN_CONTAINER=1`; not verified |
| macOS | Supported through `RUN_IN_CONTAINER=1`; not verified |
| Windows | Supported through WSL 2; not verified |

## Quick start

Check the host, then set up the repository:

```bash
make doctor
make bootstrap
```

When the stack is running, these addresses answer:

| URL | What it serves |
| --- | --- |
| <http://localhost:8081/api/docs> | OpenAPI documentation |
| <http://localhost:8081/api/graphql> | GraphQL endpoint |
| <http://localhost:8081/api/health> | Readiness report |
| <http://localhost:8081/ping> | Liveness probe |
| <http://localhost:8080> | Architecture model viewer |

[`docs/getting-started.md`](docs/getting-started.md) covers native mode, container mode, the development container, stopping and cleaning.

## AI workflow

The repository carries guidance for AI coding assistants in `AGENTS.md`, `CLAUDE.md` and `.claude/skills/`. The prompt pattern that works best is explicit and repository-aware:

> Read `AGENTS.md`, pick the matching skill, implement the change, and verify it with `make ci`.

The single list of verification targets is in the "Verification" section of [`AGENTS.md`](AGENTS.md). Other files link to it and do not repeat it.

## Everyday commands

`make help` prints every target. [`docs/make-targets.md`](docs/make-targets.md) describes each one, its class, what it needs and where its test is.

## CI model

Pull requests run the Quality, Tests, Contracts, Change control, Security, Repository and Chart testing workflows, including the smoke load profile. A draft runs the fast and the security checks; the end-to-end, contract and load checks run when it is marked ready for review. The mutation tests of the merged code and the Bats suite run every night on `main`. A weekly schedule runs the full mutation suite, a clean bootstrap, the security gates and the dev-container build. The average, stress and spike load profiles run on demand (`make load-tests`). A release is cut from `main` when conventional commits call for one. Every workflow calls the same Make targets that run locally, so a green local run of `make ci`, which includes the mutation tests of the changed code and the Bats suite, predicts a green pull request and a green night. [`docs/repository-settings.md`](docs/repository-settings.md) lists the required status checks and repository settings.

## Receiving template updates

This service was created from the VilnaCRM Rust service template and keeps the GitHub App flavour of the template sync. The guide `TEMPLATE_SYNC_APP.md` in the `.github` directory explains how updates of the template reach this repository, and [`docs/new-service.md`](docs/new-service.md) lists what a service owns.

## Cloud load testing

The k6 scenarios live in `tests/Load/`. `make load-tests` runs them locally. Profiles, budgets and the isolated environment are in [`docs/load-testing.md`](docs/load-testing.md).

## Documentation

- [`docs/README.md`](docs/README.md) — index of all documents
- [`docs/getting-started.md`](docs/getting-started.md) — prerequisites and first request
- [`docs/architecture.md`](docs/architecture.md) — layers, crates, request flow and error model
- [`docs/adr/README.md`](docs/adr/README.md) — decision records
- [`docs/new-service.md`](docs/new-service.md) — creating a service from the template
- [`docs/environment.md`](docs/environment.md) — environment variables
- [`docs/make-targets.md`](docs/make-targets.md) — Make targets
- [`docs/operations.md`](docs/operations.md) — migrations, probes, logs and shutdown
- [`docs/troubleshooting.md`](docs/troubleshooting.md) — common failures
- [`docs/federation-for-service-teams.md`](docs/federation-for-service-teams.md) — what a service exposes to join the merged API document and the federated graph
- [`docs/extension-seams.md`](docs/extension-seams.md) — where a service extends the template
- [`docs/load-testing.md`](docs/load-testing.md) — load tests
- [`docs/repository-settings.md`](docs/repository-settings.md) — repository settings
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — how to contribute
- [`SECURITY.md`](SECURITY.md) — how to report a vulnerability

## License

This project is released under [CC0-1.0](LICENSE).
