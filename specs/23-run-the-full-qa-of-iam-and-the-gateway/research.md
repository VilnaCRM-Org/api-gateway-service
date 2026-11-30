# Research: full QA, performance and threshold tightening (issue #23)

## Current state

PR #18 merged the IAM bounded context (`crates/authorization/iam/*`) and the API gateway data plane (`crates/service`) into `main`. Measured before this issue:

- Revocation (NFR-19, p99 below 1 s from a user event to a gateway `401`): paced p99 48 ms, burst of 30 p99 429 ms, burst of 100 p99 1.0–2.7 s, first event after idle 1.9–2.7 s. T32 on kind: 6.5 s steady, 18 s burst.
- Gateway on kind: 1,000 rps on 6 pods with zero `5xx`, p99 141–418 ms, dominated by CPU starvation on a shared 8-CPU host.

## Revocation pipeline findings

The chain: user-service events, IAM `user_event_consumer` (batched apply through `IamUnitOfWork::commit_batch`, `BATCH_LIMIT` 50), outbox relay (LISTEN/NOTIFY wake), policy state topic, gateway policy log tail, snapshot swap.

- **R1, relay leadership is not sticky.** `pg_try_advisory_xact_lock` per 100 ms batch (`advisory_lock_leadership.rs:48`) lets two control replicas alternate. Each switch bumps `relay_epoch` (`outbox_relay.rs:283-304`), fences the shared transactional id `iam-relay` (producer registration backoff 100–1,000 ms) and resets the anti-entropy baseline (`outbox_relay.rs:431-434`). The kind topic dumps show the epoch stepping by 2.
- **R2, same-user bursts run one transaction per event.** `batch.rs:96` ends the batch at the first repeated user; 100 events for one user cost 100 commits of 10–27 ms, matching the burst-100 p99.
- **R3, waits inside the relay batch.** A topic inspection over a new Kafka connection every 5 s (`outbox_relay.rs:56,418`, `topic_inspector.rs`) and an outbox cleanup `DELETE` every 60 s without an index on `published_at` (`outbox_store.rs:66`) run inside the publish loop.
- **R4, burst tail.** The relay's share lock on `iam_policy_epoch` (`outbox_store.rs:38`) waits for the consumer's update lock (`unit_of_work.rs:287`); the gateway publishes on a 50 ms tick (`apply_thread.rs:282`); `KAFKA_RETRY_DELAY` is 100 ms (`config.rs:1972`).
- **R5, first event after idle: not proven.** Candidates: R1 on two replicas; the consumer failure path (`RETRY_DELAY` 1 s in `user_events.rs:22`, reconnect and rejoin in `user_event_source.rs:100-113`); idle expiry of sqlx pool connections (defaults in `persistence.rs:45-48`) and of krafka connections and metadata.

## Gateway hot path findings

Already sound: the snapshot is `ArcSwap`, JWT verification is memoized in moka, routing uses matchit, the upstream connector sets `TCP_NODELAY`.

Open: no `TCP_NODELAY` on accepted client sockets (`listener.rs:344-390`, `shedding.rs:167-170`); the release profile sets only `strip`; the system allocator; a metrics registry with a global mutex per family and string allocations per event (`metrics/family.rs:76,97`, `metrics/event.rs:58-120`); blocking stdout logging (`telemetry.rs:34-38`); global mutexes and `format!` calls per request in the forwarder (`upstream.rs:151-180,389-433,447-462`); one Valkey round trip per rate policy on one connection (`valkey_rate_limit_store.rs:122-138`); middleware layers built per connection (`shedding.rs:161-166`).

## Threshold inventory

36 numeric thresholds; 6 are protected and stay unchanged by agents: the 4 health p99 budgets of `tests/Load/config.json.dist` and the 2 rules of `tests/Load/utils/thresholdsBuilder.js`. Not protected: the gateway-proxy and iam-management k6 budgets, `.github/workflows/*.yml`, the `Makefile`, crate tests (`NFR_19_TARGET` in `crates/authorization/iam/infrastructure/tests/integration/user_events/latency.rs`), `docs/`. Inconsistencies: the iam-management per-profile budgets never apply (no request is tagged `kind:budgeted`); NFR-24, NFR-33 and NFR-42 are printed, never asserted; the "within one second" Gherkin steps poll for about 3 s.

## Risks

- R1 changes relay leadership, a correctness boundary: exactly-once publication and fencing must hold. It gets an independent gate review.
- The outbox index is a migration; it must round-trip and must not lock the table for long.
- mimalloc must pass the licence policy of the protected `.cargo/deny.toml` without editing it.
- Thresholds measured on a shared 8-CPU developer machine and on GitHub runners vary; every new threshold keeps a stated headroom over the measured value.

> Assumption: the full QA findings of the stack built from `main` are added as their own epic once the QA run reports; each finding becomes one story with a regression test.
> Assumption: the EKS-only measurements stay in #20 and the mutation gate stays in #19.
> Assumption: NFR-19's 1 s target is a requirement; the test budget may be tightened below it but never loosened.
