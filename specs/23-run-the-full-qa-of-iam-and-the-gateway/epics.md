# Epics: full QA, performance and threshold tightening (issue #23)

## Epic 1: Revocation reaches every gateway within the budget

### Story 1.1: Batch same-user revocation events
Apply consecutive session-revoked and cut-off events about one user in one batch transaction, keep `user.deleted` as a barrier and batch the per-event reads of `change_of`.

**Acceptance Criteria:**
- **Given** 100 `user.session.revoked` events about one user on the user events topic
- **When** the IAM consumer applies them
- **Then** they are committed in at most 3 transactions, in event order, and the integration test measures a burst p99 below the NFR-19 budget
- **Given** a `user.deleted` event between session events of the same user
- **When** the batch is planned
- **Then** the batch ends before the deletion, and the deletion is applied after every earlier event of that user
**Depends on:** none

### Story 1.2: Keep relay leadership sticky
Replace the per-batch transaction advisory lock with a lease that a leader keeps across batches; bump `relay_epoch` together with the republish, and reset the anti-entropy baseline only on a real loss of the lease.

**Acceptance Criteria:**
- **Given** two control replicas and a quiet outbox
- **When** `relay_epoch` is read twice 60 s apart
- **Then** it has not changed, and only one replica reports relay leadership
- **Given** the leader replica stops
- **When** the other replica takes the lease
- **Then** it bumps the epoch once, fences the stale producer, republishes, and no outbox row is published twice to the policy state topic
**Depends on:** none

### Story 1.3: Move topic inspection and outbox cleanup out of the publish loop
Run the topic inspection and the outbox cleanup as their own tasks; add an index on `iam_outbox.published_at` and delete in bounded chunks.

**Acceptance Criteria:**
- **Given** a running relay
- **When** a topic inspection or an outbox cleanup is in progress
- **Then** a new outbox row is still published within one relay wake, measured by an integration test
- **Given** the new migration
- **When** it is applied and reverted on a scratch database
- **Then** both directions succeed, and the cleanup query plan uses the `published_at` index
**Depends on:** 1.2

### Story 1.4: Remove the burst tail waits
Move `relay_epoch` to its own row so the relay never waits for the consumer's batch lock, publish gateway snapshots at their due time, and lower `KAFKA_RETRY_DELAY` to 20 ms.

**Acceptance Criteria:**
- **Given** the consumer holds a batch transaction
- **When** the relay marks rows published
- **Then** the relay does not wait for that transaction, proven by an integration test with a held lock
- **Given** a gateway snapshot publish that is not yet due
- **When** its due time passes
- **Then** the snapshot is published within 5 ms of the due time, not on the next 50 ms tick
**Depends on:** 1.3

### Story 1.5: Make the first event after idle fast
Find the cause of the 1.9–2.7 s first-event delay by measuring one event after 2, 6 and 12 minutes idle, then fix it (pool idle settings, Kafka client keep-alive or metadata refresh, consumer retry path).

**Acceptance Criteria:**
- **Given** the QA stack idle for 5, 10 and 15 minutes
- **When** one user is revoked
- **Then** the next proxied request with that user's token returns `401` within the NFR-19 budget each time
- **Given** the cause found by the measurement
- **When** the fix is applied
- **Then** a regression test reproduces the idle condition and asserts the budget
**Depends on:** 1.4

## Epic 2: The gateway does less work per request

### Story 2.1: Set TCP_NODELAY on accepted sockets and build middleware once
Remove Nagle stalls on client sockets and stop rebuilding middleware layers for every connection.

**Acceptance Criteria:**
- **Given** the gateway's public and internal listeners
- **When** a client connects
- **Then** the accepted socket has `TCP_NODELAY` set, proven by a test that reads the socket option
- **Given** many connections
- **When** each is served
- **Then** the middleware layers are built once at start-up, not per connection
**Depends on:** none

### Story 2.2: Optimize the release build and the allocator
Enable link-time optimization with one codegen unit and, when the licence policy allows it, mimalloc as the global allocator.

**Acceptance Criteria:**
- **Given** the release profile
- **When** the service binary is built
- **Then** it uses link-time optimization with one codegen unit and keeps unwinding on panic
- **Given** the licence policy of `.cargo/deny.toml`
- **When** `make check-security` runs with `mimalloc` as the global allocator
- **Then** it passes, else the allocator change is dropped and the reason is recorded
**Depends on:** none
**Memory note (2026-12-02):** the default options of mimalloc doubled the resident memory against `main` (gateway idle 55.6 MiB against 26.8, `iam-control` peak 177 MiB against 70). The `prod` stage of the `Dockerfile` sets `MIMALLOC_ARENA_EAGER_COMMIT=0` and `MIMALLOC_PURGE_DELAY=0`, which brings the gateway to 31.1 MiB idle and 44.6 MiB under 800 rps and `iam-control` to a 38 MiB peak, so the allocator stays. The figures and the other variants are in [Memory and the allocator](../../docs/operations.md#memory-and-the-allocator-story-22-of-23).

### Story 2.3: Remove global locks and string formatting from metrics and logging
Replace the mutex-per-family metrics registry with pre-resolved atomic handles and make stdout logging non-blocking.

**Acceptance Criteria:**
- **Given** a proxied request
- **When** its metrics are recorded
- **Then** no global mutex is taken and the metric handles are resolved before the request
- **Given** log output on stdout
- **When** many requests log at once
- **Then** tokio worker threads do not block on the writer
**Depends on:** 2.1

### Story 2.4: Remove global locks and per-request formatting from the forwarder and rate limiting
Precompute forwarder keys, count in-flight requests per endpoint atomically, cache clients per target, and evaluate a stage's rate policies in one Valkey script.

**Acceptance Criteria:**
- **Given** a proxied request to an upstream
- **When** it is forwarded
- **Then** the forwarder takes no global mutex and reuses precomputed keys and a cached client per target
- **Given** a route with several rate policies in one stage
- **When** a request is checked
- **Then** all policies are evaluated in one Valkey round trip, and a request over a limit still returns `429` with `Retry-After`
**Depends on:** 2.3

## Epic 3: Performance thresholds match measured values

### Story 3.1: Measure the baselines after the optimizations
Run the k6 smoke, average, stress and spike scenarios with the gateway and IAM token variables set, and the revocation latency test, on the QA stack built from the branch head; record p50, p95 and p99 per scenario in `docs/operations.md`.

**Acceptance Criteria:**
- **Given** the QA stack built from the branch head with test tokens
- **When** `make average-load-tests` runs against the proxied route
- **Then** it reports zero `5xx` responses and its p99 is recorded in `docs/operations.md`
- **Given** the revocation latency test
- **When** it runs five times
- **Then** the highest p99 of the five is recorded as the revocation baseline
**Depends on:** 1.5, 2.4

### Story 3.2: Tighten the non-protected thresholds
Set every non-protected k6 budget, integration latency assertion and documented budget to the measured value plus the stated headroom; tag the iam-management requests so their per-profile budgets apply; assert NFR-24, NFR-33 and NFR-42; make the "within one second" Gherkin steps poll for at most 1 s.

**Acceptance Criteria:**
- **Given** the baselines of story 3.1
- **When** a threshold file is changed
- **Then** every new value is lower than or equal to the old one and the diff touches no file listed in `protected-config.toml`
- **Given** an iam-management k6 request of a budgeted profile
- **When** the scenario runs
- **Then** the request carries the tag `kind:budgeted` and a breach of its budget fails the run
- **Given** the integration tests that print NFR-24, NFR-33 and NFR-42
- **When** a measured value exceeds its budget
- **Then** the test fails
**Depends on:** 3.1

## Epic 4: The QA findings of main are fixed

### Story 4.1: Fix QA findings 1
As a feature engineer,
I want the QA FAIL rows of run 1 fixed,
So that QA passes on HEAD.

**Acceptance Criteria:**
- **Given** a malformed path id, **When** `GET /api/roles/not-a-uuid`, `GET /api/upstreams/xyz`, `GET /api/routes/zzz` or `GET /api/bulk-operations/xyz` is probed, **Then** the response is `400` with the "Invalid identifier" problem document of the OpenAPI snapshot (observed: `422 validation-failed`)
- **Given** `IAM_NAMESPACE` unset and `POST /api/upstreams` with `namespace: "iam"`, **When** it is probed, **Then** the `422 reserved` answer matches `docs/environment.md`, which names IAM's own namespace as refused (observed: the docs name only `kube-system` and `kube-public`)
- **Given** `POST /api/routes` with `cors.origins: ["http://insecure.test"]`, **When** it is probed, **Then** the response is `422` naming the field, because FR-57 and FR-89 require exact https origins (observed: `201`)
- **Given** `POST /api/routes` with `graphql: true` and no `bodyLimitBytes`, **When** it is probed, **Then** the created route has `bodyLimitBytes` 65536 per FR-60, and the OpenAPI description states that default (observed: 1048576)
**Depends on:** none
