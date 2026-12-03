# PRD: full QA, performance and threshold tightening (issue #23)

## Executive Summary

Run a full black-box QA of the merged IAM bounded context and API gateway, fix every failure, remove the known causes of slow revocation, cut the per-request work of the gateway, and tighten every non-protected performance threshold to measured values. No API contract changes are planned; a QA fix that needs one updates the contract snapshots in the same story.

## Functional Requirements

- **FR-1** (issue criterion 1): `GET /ping` on the gateway returns `200` while the stack built from the branch head runs.
- **FR-2** (issue criterion 2): `GET /api/health` returns `204` with no body when every dependency is healthy on that stack, as the OpenAPI contract states (amended 2026-12-02 with the issue owner's approval; the issue text says `200`, which the contract never returned).
- **FR-3** (issue criterion 3): a proxied `GET /api/users/{id}` with a valid bearer token for an allowed route returns the upstream's `200`; without a token it returns `401` with an `application/problem+json` body.
- **FR-4** (issue criterion 6): every failure of the full black-box QA of `main` is fixed at its root cause with a regression test, and the QA on the branch head reports no failure.
- **FR-5** (issue criterion 4): consecutive `user.session.revoked` and cut-off events about the same user are applied in one batch transaction; `user.deleted` stays a batch barrier; the order of events per user is preserved.
- **FR-6** (issue criterion 4): exactly one control replica holds relay leadership until it loses its lease; a leader that keeps its lease never bumps `relay_epoch` and never resets its anti-entropy baseline; publication stays exactly-once per outbox row with fencing on a real takeover.
- **FR-7** (issue criterion 4): the relay's topic inspection and outbox cleanup run outside the publish loop; the cleanup uses an index on `published_at` and deletes in bounded chunks.
- **FR-8** (issue criterion 4): the gateway publishes a snapshot at its due time, not on the next tick; the relay's epoch row does not contend with the consumer's batch lock.
- **FR-9** (issue criterion 4): the first revocation event after 5, 10 and 15 minutes idle reaches the gateway within the NFR-19 budget; idle connection expiry of PostgreSQL pools and Kafka clients never adds more than 100 ms.
- **FR-10** (issue criterion 5): the gateway sets `TCP_NODELAY` on accepted client sockets and builds its middleware layers once.
- **FR-11** (issue criterion 5): the gateway's per-request metrics, logging, forwarding and rate limiting avoid global mutexes and per-request string formatting on the hot path; rate policies of one stage are evaluated in one Valkey round trip.
- **FR-12** (issue criterion 5): the release build uses link-time optimization with one codegen unit, and a faster global allocator when the licence policy allows it.
- **FR-13** (issue criterion 5): every non-protected k6 budget, integration latency assertion and documented latency budget equals the measured value plus a stated headroom; the iam-management per-profile budgets apply to tagged requests; NFR-24, NFR-33 and NFR-42 are asserted, not only printed; the "within one second" Gherkin steps poll for at most 1 s.

## Non-Functional Requirements

- **NFR-1**: revocation p99 below 1 s (NFR-19 of #8) for a burst of 100 events about one user and for the first event after idle, measured by the integration test and on the QA stack; the test budget may be tightened below 1 s, never loosened.
- **NFR-2**: the k6 average-load scenario against a proxied route has zero `5xx` responses.
- **NFR-3**: thresholds only tighten: no k6 budget, latency assertion, timeout or quality key is loosened, and no file listed in `protected-config.toml` is edited without the owner's approval (amended 2026-12-03: the owner approved the mutation-matrix resize, which edits `tests/CLI/bats/ci_scripts.bats`; see `run-summary.md`).
- **NFR-4**: every change keeps 100 % line and function coverage and passes the verification list of `AGENTS.md`.
- **NFR-5**: the outbox index migration round-trips and does not block writes on `iam_outbox` for more than one second on the QA data set.
- **NFR-6**: relay leadership keeps the guarantees of ADRs on the relay: no duplicate publication across a takeover, fencing of a stale leader.

## Product Scope

In scope: the QA of `main`, the revocation pipeline (`crates/authorization/iam/*`, `crates/service/src/bootstrap/outbox_relay.rs`), the gateway pipeline (`crates/service`), k6 scenarios under `tests/Load/`, integration latency tests, Gherkin steps, `docs/operations.md`.

Out of scope: EKS-only measurements (#20), the mutation gate (#19), protected configuration, new API operations.
