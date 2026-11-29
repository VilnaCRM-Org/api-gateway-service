# 0032. Forwarding client credentials needs its own grant key

Status: accepted. Owner decision of 2026-11-29; it amends FR-56 of `specs/8-iam-scaffolding-and-spikes/prd.md` and the rule table of FR-4.

Planning decisions: requirements FR-4, FR-56, FR-57 and FR-68 of the `prd.md` of `specs/8-iam-scaffolding-and-spikes/`, and [ADR 0022](0022-security-controls-of-iam-and-the-gateway-edge.md), control 6.

## Context

An upstream flagged `forwardCredentials` receives the caller's bearer token and the `__Host-auth_token` cookie from the gateway (FR-68); every other upstream receives only the `X-IAM-*` principal headers. The flag therefore decides which backend can read a user's session secret.

Before this record, a write on an upstream of catalogue service S needed `iam:route:{S}` or `iam:route:*` (`RouteScopeGuard`), and nothing more. An operator who may manage the routes of one service could register or change an upstream of that service that points at a Service the operator controls and turn on `forwardCredentials`: from then on, the gateway would hand the tokens of every caller of the service's routes to that backend. Managing the routes of a service is an operational right; reading the credentials of its callers is a different and far larger one, and the two should not travel together.

## Decision

Setting `forwardCredentials` to `true` on an upstream needs the reserved grant key `iam:upstream:credentials`, besides the route key of the catalogue service:

- Creating an upstream with `forwardCredentials = true` needs the key.
- An update that turns the flag on (the stored upstream does not forward, the updated one does) needs the key. An update that moves the destination (namespace, service name, port, protocol or catalogue service) of an upstream that forwards needs it too, because the tokens would reach a place that nobody holding the key approved. An update that turns the flag off, or that changes only a tuning member (timeouts, limits) of an upstream that already forwards, does not.
- A request that lacks the key returns 403 with a problem document (GraphQL `extensions.code = FORBIDDEN`) and is recorded as a rejected attempt with the reason `forward_credentials_forbidden`, like every other guard refusal (FR-49). The route-scope check comes first: a caller without the route key of the service gets `route_scope.denied`.
- The key is global, like `iam:route:anonymous`: it has no service segment, because the flag changes what the backend of the upstream can read and not which routes the caller may write. It is held by `iam-platform-admin` (`PlatformAdministrator::GRANTS`) and by no other seeded role, and it is granted under the escalation rules of FR-25 like every reserved key.
- The check runs in `GuardedUnitOfWork` (`GuardCheck::Upstream`, `ForwardCredentialsGuard`) against the stored policy, in the transaction of the change, so a concurrent change of the actor's roles cannot let a stale decision through.
- The declarative route configuration (`PUT /api/route-configurations/{host}`) and the bulk operations only reference an upstream by id and cannot set the flag, so no other write path needs the check. The seeded `iam-control` upstream, which forwards credentials, is written by the system actor of `iam-bootstrap`, which acts without a guard.

## Consequences

- An administrator that holds only route keys can still create, update and delete the upstreams of its services, but cannot make one of them receive credentials. Upstreams that already forward keep working, and the holders of the route key can still tune them and turn the flag off; turning the flag on and moving the destination of a forwarding upstream are guarded.
- A role that an earlier run of `iam-bootstrap` seeded lacks the key, and no later path adds it: the grants of a system role cannot be changed (FR-22, SI-6), a custom role cannot grant a key its grantor does not hold (FR-25), and the bootstrap refuses once an administrator is active. No environment runs IAM before this record, so no migration reconciles the stored grants. A database that an earlier build of this branch bootstrapped must be reset and bootstrapped again; the break-glass re-run of the bootstrap, which is possible only without an active administrator, replaces the grants of `iam-platform-admin` with the seeded ones, and the operations guide says so. A deployment that gains a database bootstrapped before the key existed needs a forward-only migration that adds the key to the stored grants of `iam-platform-admin` and publishes a new policy version.
- The REST and GraphQL contracts do not change in shape: only the documented 403 case and the description of `forwardCredentials` grow, so the contract snapshots change in text only.
- Evidence: unit tests of `ForwardCredentialsGuard`, of both command handlers and of `GuardedUnitOfWork`, and the e2e scenarios of `features/iam_upstreams.feature` for the allowed and the refused case over REST and GraphQL.
