# Product brief: full QA, performance and threshold tightening (issue #23)

## Problem

IAM and the gateway are merged, but the last QA covered only re-test items, revocation misses its 1 s target in bursts and after idle periods, and the performance thresholds in CI and locally are loose or inert.

## Users

- Platform operators, who rely on revocation reaching every gateway within 1 s.
- Client services and end users, whose requests cross the gateway on every call.
- Maintainers, who rely on CI thresholds to catch performance regressions.

## Goals

1. Every bug a full black-box QA of `main` finds is fixed with a regression test.
2. Revocation meets p99 below 1 s for a burst of 100 events about one user and for the first event after 5 minutes idle.
3. The gateway hot path does less work per request and per connection.
4. Every non-protected performance threshold equals the measured value plus a stated headroom, and every threshold that is printed is also asserted.

## Scope

In: the QA of IAM and the gateway, the revocation pipeline, the gateway request pipeline, k6 budgets, integration latency assertions, `docs/operations.md`.
Out: EKS-only measurements (#20), the mutation gate (#19), any file listed in `protected-config.toml`.

## Success criteria

- The full QA on the branch head reports no failure (issue criterion 6).
- `GET /ping` and `GET /api/health` return `200` on the branch stack (criteria 1, 2).
- A proxied request returns the upstream's `200` with a valid token and `401` without one (criterion 3).
- Revocation p99 below 1 s for idle-first and burst-of-100 (criterion 4).
- The k6 average-load scenario has no `5xx` and meets the tightened p99 (criterion 5).
