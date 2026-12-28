# Service targets

The targets that api-gateway-service adds to the template's Makefile. They are defined in make/service.mk, which the `Makefile` loads with `-include`, so a template sync never changes them. The template's targets are documented in [make-targets.md](make-targets.md); the documentation check requires every target of make/service.mk to have a row here.

## All service targets

| Target | Class | Needs | In `make ci` | Help text |
| --- | --- | --- | --- | --- |
| `bench-spikes` | TOOL | none | no | Run the phase-0 spike benches (RS256 verify, GraphQL parse); never part of make ci |
| `chart-lint` | TOOL | Helm | no | Lint deploy/chart with the test and prod values; never part of make ci |
| `chart-render` | TOOL | Helm, Python with PyYAML | no | Render deploy/chart for test and prod and check the renders against the admission rules; never part of make ci |
| `chart-rules-test` | TOOL | Docker, Helm, Python with PyYAML | no | Test that the alert rules of deploy/chart fire and stay quiet as intended; never part of make ci |
| `chart-test` | TOOL | Helm with helm-unittest | no | Run the helm-unittest suites of deploy/chart; never part of make ci |
| `check-additive-migrations` | TOOL | none | no | Fail when a new migration drops, renames, truncates or retypes something without a reason, against base_ref; never part of make ci |
| `k3d-down` | TOOL | k3d | no | Delete the k3d cluster of k3d-up with its registry, keys and passwords; never part of make ci |
| `k3d-drill` | TOOL | Docker, k3d, kubectl, Bats (`make bootstrap`) | no | Lose and restore the Kafka policy topic in the cluster of k3d-up; about 15 minutes; never part of make ci |
| `k3d-test` | TOOL | Docker, k3d, kubectl, Bats (`make bootstrap`) | no | Run the cluster tests of tests/k3d against the cluster of k3d-up; never part of make ci |
| `k3d-up` | TOOL | Docker, k3d, kubectl, Helm, Python with PyYAML, openssl, jq, a checkout of bootstrap-infrastructure | no | Start a disposable k3d cluster with the platform charts (PLATFORM_DIR) and install deploy/chart in it; never part of make ci |
| `schemathesis-iam` | TOOL | Docker | no | Run Schemathesis with an ephemeral ROLE_SERVICE token so it reaches the IAM operations past the 401; never part of make ci |
| `stop` | HOST | Docker | no | Stop the development environment; `make/service.mk` exports `COMPOSE_PROFILES=*` for this target so that the profiled services (iam-gateway, gateway-stub, federation-stub, federation-router) stop too |
| `test-chart` | TOOL | Docker, Helm with helm-unittest, Python with PyYAML | no | Lint, unit-test and render deploy/chart, check the renders and test the alert rules; never part of make ci |
| `test-delivery-scripts` | TOOL | Bats (`make bootstrap`), Python with PyYAML, curl, jq, openssl | no | Run the tests of the migration, verify, drill and platform scripts against local stubs; never part of make ci |
| `test-deployed-smoke` | TOOL | curl, jq | no | Check the gateway at SITE_URL with read-only requests; never part of make ci |
| `test-deployed-smoke-prod-safe` | TOOL | curl, jq | no | The same check under the name that the shared workflow uses for prod; never part of make ci |
| `verify-image` | TOOL | Docker | no | Build the image that verifies a deployed gateway (VERIFY_STAGE=verify or drill); it is never pushed; never part of make ci |

## `bench-spikes`

Runs the criterion benches of `crates/service/benches/spikes/main.rs` with `cargo bench --locked -p service --bench spikes` and copies the output to `target/reports/bench-spikes/spikes.txt`. It measures RS256 verification with one and with three trusted keys tried newest first, and `async-graphql-parser` on generated documents of 1, 5, 8 and 64 KiB. After criterion's own estimates, a latency pass times 10 000 calls of every operation one by one and prints the median and the p99 per operation, together with the CPU model of the host.

The RSA key pairs are generated through `aws-lc-rs` when the bench starts and the tokens are signed then; no key and no token is stored in the repository. The figures are measurements of the host that ran the bench and are recorded as such in [spikes/phase-0.md](spikes/phase-0.md); they are never gate values, which is why the target is not part of `make ci`.

## `check-additive-migrations`

Runs `scripts/ci/check-additive-migrations.sh` over every `*.up.sql` file that is new or changed against `base_ref`, the uncommitted ones included. Migrations run before the new release starts, while the old one still serves, so a new migration may only add. The script refuses `DROP` (except `DROP NOT NULL`), `RENAME`, `TRUNCATE` and a changed column type, also inside strings and function bodies, because those can be executed. The line `-- additive-ok: <reason>` in the file accepts a deliberate exception. The rule and the two-release way around it are in [operations.md](operations.md#migrations-and-rollback).

## `schemathesis-iam`

Runs `make schemathesis-validate` with credentials for IAM's own operations, which require a bearer token (`bearerAuth`) and answer 401 without one. `scripts/schemathesis-iam.sh` generates an RSA key pair with `openssl` in a temporary directory, signs a ten-minute `ROLE_SERVICE` token with RS256 that names the audiences `JWT_AUDIENCE` and `JWT_CALLER_AUDIENCE` (the caller rule of FR-3), mounts the public half as the key file of the service under test through `JWT_PUBLIC_KEYS_HOST_FILE`, and passes the token to Schemathesis as an `Authorization` header through `SCHEMATHESIS_FLAGS`. Schemathesis therefore reaches the token-resolution operation past the 401 and checks its documented responses. The token names the service principal `schemathesis`, so in the isolated load-test environment the script first runs `service iam-bootstrap --admin-service schemathesis` in the production container: the principal becomes the first IAM administrator of that empty database (see [the first IAM administrator](operations.md#the-first-iam-administrator)). With `SCHEMATHESIS_URL` set, the script targets that service and bootstraps nothing.

No key and no token is committed or kept: the temporary directory is removed on every exit path, and the template `Makefile` and `make/gates.mk` are unchanged. The plain `make schemathesis-validate` of `make ci` keeps running without a token, so it checks the 401 path of the IAM operations only.

## `k3d-up`, `k3d-test`, `k3d-drill` and `k3d-down`

`k3d-up` creates the cluster `gateway-e2e` with `scripts/ci/k3d.sh` and installs the image `APP_IMAGE` (by default `api-gateway-service-app:prod`) with `deploy/chart`. `PLATFORM_DIR` names a checkout of bootstrap-infrastructure, whose charts are used unchanged. `k3d-test` runs the suites of `tests/k3d/`, or those named in `K3D_SUITES`; `k3d-drill` runs the suite that loses the Kafka policy topic. `k3d-down` deletes the cluster and everything that was generated for it. [k3d.md](k3d.md) has the commands and says what is not real in the cluster.

## `test-chart`

Runs the four chart targets `chart-lint`, `chart-test`, `chart-render` and `chart-rules-test` in one go through `scripts/ci/test-chart.sh`, as the workflow `chart-testing.yml` does on every pull request. The script resolves the library chart in a temporary copy, so nothing is written to the repository. [helm-chart.md](helm-chart.md#run-the-checks) lists the tools, the environment variables and what each mode checks.

## `test-delivery-scripts`

Runs the Bats files of `tests/delivery/`: the migration check, the guard, the seed, the read-only checks and the lane runner of the deployed verification, the search in the archive, the loss of a pod and the Kafka state drill. Then it runs the Python tests of `scripts/service/`: the sealing of the values of an environment, the check for values that are still missing, and the agreement of the reviewed routes with the route files ([platform.md](platform.md)). The scripts talk to a stub HTTP server and stand-in tools on the loopback interface, never to a real environment. The files live outside `tests/CLI/bats/`, because that directory is protected.

## `test-deployed-smoke` and `test-deployed-smoke-prod-safe`

Run the profile `smoke` of `deploy/verify/run.sh` against `SITE_URL`, for example `https://api.vilnacrmtest.com`, with the requests of `deploy/verify/probes.json`. They send `GET` only and need no credential. Both run the same suite: the shared verification workflow of the organisation adds `-prod-safe` to the name of a target in prod. The report is in `target/verify`. See [operations.md](operations.md#after-every-release).

## `verify-image`

Builds `deploy/verify/verify.Dockerfile` as `iam-verify:local`, or as `iam-drill:local` with `VERIFY_STAGE=drill`. The first holds k6, Schemathesis and the verify scripts, the second also the Kafka command-line tools and the drill. Nothing is pushed. [operations.md](operations.md#verify-a-deployed-release) says how a run is configured.
