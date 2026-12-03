# Architecture: full QA, performance and threshold tightening (issue #23)

## Tech Stack

- Rust 1.99.1, edition 2024.
- Crates of `[workspace.dependencies]` the change touches: `axum`, `hyper`, `hyper-util`, `tokio`, `sqlx`, `krafka`, `redis`, `arc-swap`, `moka`, `matchit`, `tracing`, `tracing-subscriber`.
- Crate the change may add: `mimalloc`, only when the licence policy accepts it.

## Placement

- Batching of same-user events: `crates/authorization/iam/application` (`apply_user_revocation_event/batch.rs`).
- Relay lease, epoch row and side tasks: `crates/authorization/iam/infrastructure` (leadership, outbox store) and `crates/service/src/bootstrap/outbox_relay.rs`.
- Outbox index: a new migration under `migrations/` with its `.sqlx` metadata.
- Gateway publish timing: the gateway apply thread in `crates/service`.
- Socket options, middleware, metrics, logging, forwarder and rate-limit store: `crates/service`.
- Release profile and allocator: the workspace `Cargo.toml` and the service binary's `main.rs`.
- Thresholds: `tests/Load/` (non-protected files only), integration tests, `features/`, `docs/operations.md`.

No new bounded context is needed.

## Constraints

- (a) Commit convention: every story commit is written `<type>(#23): story N.M <title>`, for example `perf(#23): story 1.1 batch same-user revocation events`. Commits run with the git hooks active, on the checked-out branch `feat/23-run-the-full-qa-of-iam-and-the-gateway`, never on `main`, and Ralph never pushes.
- (b) Story dispatch: a story whose `Depends on:` stories are done is independent. When the `rust-backend-sdlc:rust-implementer` agent is available, independent stories may run as parallel subagents under the DB rule; otherwise implement stories sequentially under the same DB rule. DB rule: parallel agents may run only the DB-free keys make.format (`make format`), make.lint_code (`make lint-code`), make.unit_tests (`make unit-tests`), make.architecture (`make architecture`) and make.complexity (`make complexity`). The DB-backed keys make.setup_test_db (`make setup-test-db`), make.integration_tests (`make integration-tests`), make.tests_with_coverage (`make tests-with-coverage`), make.e2e_tests (`make e2e-tests`) and make.sqlx_prepare (`make sqlx-prepare`) run in one serialized verify step at a time.
- Thresholds only tighten. Never loosen a k6 budget, latency assertion, timeout or quality key.
- Never edit a file listed in `protected-config.toml`, including `tests/Load/config.json.dist` health budgets, `tests/Load/utils/thresholdsBuilder.js`, `.cargo/deny.toml`, `make/gates.mk`, `.config/nextest.toml`, `scripts/with-load-test-stack.sh` and `tests/CLI/bats/`.
- Never run `make start`, `make down` or `docker compose up|down|rm` on the default compose project, and never run `make migrate-rollback`; measurement stacks use the project `api-gateway-service-qa`.
- Use only test tokens from `target/rust-sdlc/kind/secrets/mint.sh`; never print a token.
- Relay leadership changes keep exactly-once publication and fencing of a stale leader; they get an independent gate review before commit.
- Every new threshold states its measured value and headroom in `docs/operations.md`.
- Keep the 4-core machine limits: at most one e2e run and two other test runs at a time, at most 4 test workers.
- No `#[allow]`; `#[expect]` only with a reason; no coverage or mutant exclusions.
