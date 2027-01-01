# Operations

Runbooks for operating the service and for maintaining the repository that hosts it. Every command named here is a Make target (see `docs/make-targets.md`) or a command of the `service` binary. Variable names and defaults are listed in `docs/environment.md`.

## Contents

- [Migrations and rollback](#migrations-and-rollback)
- [Migration notes for issue #23](#migration-notes-for-issue-23)
- [Migration notes for issue #29](#migration-notes-for-issue-29)
- [CORS preflights and cross-site cookie requests](#cors-preflights-and-cross-site-cookie-requests)
- [Test traffic](#test-traffic)
- [Health-probe runbook](#health-probe-runbook)
- [Anti-entropy alerts](#anti-entropy-alerts)
- [Resync the policy state](#resync-the-policy-state)
- [Revoke sessions and cut off tokens](#revoke-sessions-and-cut-off-tokens)
- [User service events](#user-service-events)
- [Inspect policy propagation](#inspect-policy-propagation)
- [IAM runbooks](#iam-runbooks)
- [Service principals for automation](#service-principals-for-automation)
- [Verify a deployed release](#verify-a-deployed-release)
- [The state drill](#the-state-drill)
- [Measure the capacity of a cluster](#measure-the-capacity-of-a-cluster)
- [Database roles](#database-roles)
- [The archive of access decisions](#the-archive-of-access-decisions)
- [Rebuildability of a gateway pod](#rebuildability-of-a-gateway-pod)
- [Results of the benchmark and fault runs](#results-of-the-benchmark-and-fault-runs)
- [Performance baselines (issue #23)](#performance-baselines-issue-23)
- [The first IAM administrator](#the-first-iam-administrator)
- [Anonymous routes and the User service reference configuration](#anonymous-routes-and-the-user-service-reference-configuration)
- [Logs and request ids](#logs-and-request-ids)
- [Metrics](#metrics)
- [Shutdown sequence](#shutdown-sequence)
- [Docs hosts and the merged OpenAPI document](#docs-hosts-and-the-merged-openapi-document)
- [The federated route and its router sidecar](#the-federated-route-and-its-router-sidecar)
- [The federation router sidecar in Kubernetes](#the-federation-router-sidecar-in-kubernetes)
- [Platform resources](#platform-resources)
- [Toolchain update procedure](#toolchain-update-procedure)
- [Tool-version review](#tool-version-review)
- [First measurements](#first-measurements)
- [Build caches in CI](#build-caches-in-ci)
- [Mutation runtime budget](#mutation-runtime-budget)
- [Protected-change requests](#protected-change-requests)
- [Accepted findings: `.trivyignore` and `.gitleaksignore`](#accepted-findings-trivyignore-and-gitleaksignore)

## Migrations and rollback

Migrations are plain SQL files in `migrations/` at the workspace root, written as reversible pairs: `<UTC timestamp>_<snake_case_name>.up.sql` and `.down.sql`. They are embedded in the `service` binary, so the production image needs neither `sqlx-cli` nor the directory. The service never migrates on start: `serve` starts without touching the schema, and migrating is a separate step.

| Task | Command | Result |
| --- | --- | --- |
| Apply every pending migration to the development database | `make migrate` | `applied the pending migrations` with their `count` on stderr; nothing changes when none is pending |
| Revert the most recently applied migration | `make migrate-rollback` | `reverted the migration` with its `version` on stderr, or `nothing to revert` |
| Create a new reversible pair | `make create-migration name=<snake_case_description>` | an empty `.up.sql` and `.down.sql` |
| Refresh the committed query metadata after a query changed | `make sqlx-prepare` | updated files in `.sqlx/`, committed with the migration |

Both migration commands and `iam-bootstrap` wait for the database first: one attempt per second until `DATABASE_WAIT_TIMEOUT` elapses (default 30 seconds). Only a failed connection, a server that starts or stops and a full server are tried again. Any other answer, such as a wrong password or an untrusted certificate, ends the command at once with status 1. Each failed attempt is a log entry `waiting for database` with `attempt`, `error.kind` and `error`. When the database stays unreachable the command exits with status 1, and the entry `command failed` says why. An invalid configuration exits with status 2.

Migrations run under `DATABASE_STATEMENT_TIMEOUT` like every statement of the service (default 5 seconds, accepted range 1 millisecond to 24 days; PostgreSQL treats 0 as "no limit", so 0 is rejected). A statement that runs longer is cancelled with `canceling statement due to statement timeout`, the command exits with status 1 and the compose service `app`, which waits for `migrate`, does not start. Before a long migration such as an index build or a backfill, raise the variable for the migrate step only, for example `DATABASE_STATEMENT_TIMEOUT=30m make migrate`, or set it in the environment of the `migrate` container.

In a deployed environment the production image runs the same step with its first argument: `migrate` applies and `migrate revert` reverts. The compose files run it as the one-shot service `migrate`, which the service `app` waits for.

Rules:

1. An applied migration is never edited. A migration that has reached `main` may already have run in other environments; correct it with a new migration.
2. Every migration belongs to one bounded context and touches only that context's tables.
3. Write the `.down.sql` file so that it undoes the `.up.sql` file, and run `make migrate-rollback` followed by `make migrate` once before you commit the pair.
4. Commit `.sqlx/` together with the migration when a query changed, or the offline build fails.
5. A migration only adds. It runs before the new release starts, while the old one still serves, so the old release must work with the new schema. `make check-additive-migrations` refuses a new migration that drops, renames, truncates or retypes something. Remove a column in two releases: the first stops using it, the second drops it with the line `-- additive-ok: <reason>` in the file.

Rollback of a deployment:

1. Stop or scale down the new version when it cannot run against the older schema.
2. Run `migrate revert` once per migration of the failed release, newest first. Each call reverts exactly one migration.
3. Deploy the previous image.
4. Check the readiness endpoint `GET /api/health` (see the next section).

A `.down.sql` file that drops a column or table destroys data. Take a backup before a rollback in production and decide whether to restore it.

## The first IAM administrator

The seeded upstream points at the namespace in `IAM_NAMESPACE`, or at `iam` when it is unset. After a move to another namespace, run `--repair-routes`.

IAM has no API operation that creates its first administrator, so a new environment is bootstrapped with a command of the `service` binary, run in production as the `iam-bootstrap` Job (the same image and environment as `serve`; the command needs `DATABASE_URL` and the other variables of `docs/environment.md`, and a database pool of at least two connections, because the command holds one connection for its lock while it works on another):

```bash
service iam-bootstrap --admin-user <uuid>
service iam-bootstrap --admin-service <service-name>
service iam-bootstrap --without-admin
service iam-bootstrap --admin-user <uuid> --iam-host <host>
service iam-bootstrap --repair-routes --iam-host <host>
service iam-bootstrap --admin-user <uuid> --principal <name>=system:serviceaccount:<namespace>:<account>
```

Exactly one of `--admin-user`, `--admin-service` and `--without-admin` is required, except with `--repair-routes`, which takes none of them. `--without-admin` is for an environment [without a user yet](platform.md#the-first-administrator): the run does everything below except the role `iam-platform-admin` and its assignment, and neither changes an administrator that exists nor restores keys that the role lacks. The tables must exist, so run `service migrate` first. Under a PostgreSQL transaction-level advisory lock it registers IAM's own specifications (as `serve` does), creates the system role `iam-platform-admin` with `rest:iam:*`, `gql:iam:*` and every reserved key (`iam:validate:*`, `iam:grant:*`, `iam:grant:sensitive`, `iam:grant:wildcard`, `iam:spec:*`, `iam:audit:read`, `iam:revoke:sessions`, `iam:revoke:global`, `iam:policy:resync`, `iam:route:anonymous`, `iam:route:*`, `iam:upstream:credentials`, `iam:trusted-document:read`, `iam:trusted-document:write`, `iam:subgraph:read` and `iam:subgraph:write`), assigns it at global scope to the user or the service principal and commits one audit record with the actor `system:bootstrap`. A system role cannot be renamed, changed or deleted through the API.

| Exit status | Meaning |
| --- | --- |
| 0 | The administrator was created, or an earlier run with the same options created it; the command logs `bootstrapped` (`already bootstrapped` in a repeated run) with the `subject_id` `user:<uuid>` or `service:<name>`, one such entry with the `role` per principal, then `seeded the IAM upstream and routes` with the `host` or, without `--iam-host`, `no IAM routes seeded: --iam-host is absent`. With `--without-admin` the first entry is `no administrator named: --without-admin is set`. With `--repair-routes` it logs `repaired the IAM upstream and routes` with the `host`. |
| 1 | Another subject holds a permanent global assignment of `iam-platform-admin`, one without an expiry, and the named one does not (nothing changed), the role or its assignment changed during the run (run the command again), `--role` names an unknown role, or the database is not reachable or not migrated (the entry `command failed` says which). |
| 2 | None or more than one of the three options, a value that is no UUID (`--admin-user`) or no service name (`--admin-service`), a value of `--iam-host` that is no lower-case host name, `--repair-routes` without `--iam-host` or together with a subject or principal option, a malformed or repeated `--principal` or `--role`, or an invalid configuration (one entry `invalid configuration` with `variable` and `reason` per problem). Nothing changes. |

Of two runs that start together on an empty database for two different administrators exactly one exits 0 and the other exits 1.

### Service principals for automation

A Job that registers routes, or the state drill, calls the management API with the token of its own Kubernetes service account ([ADR 0036](adr/0036-kubernetes-service-account-tokens-for-automated-callers.md)). The service has this off by default; the chart switches it on for User service. It needs four things:

1. The platform allows `iam-control` to create a `tokenreviews.authentication.k8s.io` object and to reach the API server. The admission rules refuse both in the chart of a service.
2. `iam-control` runs with `SERVICE_ACCOUNT_AUDIENCE=api-gateway` and the accounts in `SERVICE_ACCOUNT_ALLOWLIST`.
3. `SERVICE_ACCOUNT_ROUTES` has the [reviewed routes](#the-reviewed-routes-of-a-service) of each route registrar.
4. The bootstrap Job gives each principal its role and declares its upstream. The chart fills the variables and these options from one value, `serviceAccounts.principals`.

```bash
service iam-bootstrap --admin-user <uuid> --principal users=system:serviceaccount:users:route-registrar
service iam-bootstrap --admin-user <uuid> --principal drill=system:serviceaccount:api-gateway-test:state-drill --role drill=policy-drill
```

| Role | What it may do |
| --- | --- |
| `route-registrar` (the default) | Read and replace the route set of a host, list and read upstreams, and list rate policies. Writes are limited to the service that has the name of the principal, and to its reviewed routes. |
| `policy-drill` | Start a policy resync, read a bulk operation and read the policy status. |

`--principal` and `--role` may be repeated. A run with the same options restores what it declares and changes nothing else: grants that the role lacks come back, and an assignment that expires or has expired becomes permanent. For the administrator this holds only while no other subject has a permanent assignment of `iam-platform-admin`; otherwise the run exits with 1 and changes no role, assignment or route. A new `--role` for a known principal adds that role and keeps the old one, so revoke the old one through the API. The command never removes a principal: to take one away, delete it from the allow-list and from the options of the bootstrap Job first, then revoke its role through the API. Remove its routes before that. The upstream that the Job declared stays as a system entry, which the API does not delete; without a route it gets no traffic. An expiry alone does not last, because the next run removes it.

#### The reviewed routes of a service

A token of a route registrar comes from the pipeline of another repository. So this repository says what that service may ever expose, and a change of it is a reviewed change here. `SERVICE_ACCOUNT_ROUTES` holds one entry per principal:

```json
{
  "users": {
    "hosts": ["users.example"],
    "pathPrefixes": ["/api/users"],
    "anonymous": ["POST /api/users"],
    "origins": ["https://app.example"],
    "operationOrigins": { "POST /api/users": ["https://www.example"] },
    "upstream": { "service": "users-web", "port": 8080, "forwardCredentials": true }
  }
}
```

- The account may write a route only on one of the hosts, and only at or below one of the prefixes. `/api/users` covers `/api/users/{id}` and not `/api/users-export`. A pattern with a parameter or a rest before the end of the prefix is refused.
- It may open exactly the operations in `anonymous` to callers without a token. An audit-only route and any other anonymous route still need `iam:route:anonymous`. It may close an open route of its own.
- A CORS policy of its routes may name the browser origins in `origins`. An origin in `operationOrigins` is allowed on that one operation only, and only while the policy of the route has `allowCredentials: false`. A route with several methods needs the origin for each of them. `operationOrigins` may be left out.
- It cannot take a rate policy off a route, and it cannot delete a route that has one. So when an administrator puts a limit on a route, the route file of the service has to name the policy too, or the next registration gets 403. An administrator can remove the limit again.
- It may delete routes only where it may write them.
- `upstream` is where the traffic goes. Its name is the name of the principal, and its namespace is that of the account, so no entry can point elsewhere. A route of the account forwards to this upstream and to no other of the same service. The bootstrap Job writes it as a system entry, which the API refuses to change. An upstream of the same name and service that a person created before becomes such an entry; one of another service stops the Job.
- Without an entry a listed account can write no route, and `iam-bootstrap` refuses to give it the role `route-registrar`.
- People and services with other roles are not limited by the list. An entry changes no route that exists: when an operation leaves the list, the stored route stays as it is, also when the same file is registered again. An administrator closes or deletes it.

A refusal is 403 and an audit record with the reason `route_review.denied`. For User service the list is in `deploy/chart/values.yaml`, with the host in the file of each environment. A test compares it with `deploy/routes/<env>/user-service.json`, so neither changes alone.

#### Register the routes of a service

`service route-register` replaces the routes of one service with those of a file. The Job of a release runs it from the image of this repository, with [four variables](environment.md#route-registration):

```yaml
containers:
  - name: register
    image: ghcr.io/vilnacrm-org/api-gateway-service@sha256:<digest>
    command: [/app/service, route-register]
    env:
      - { name: ROUTE_SERVICE, value: users }
      - { name: ROUTE_FILE, value: /routes/routes.json }
      - { name: ROUTE_GATEWAY_URL, value: "http://iam-control.<namespace of the gateway>.svc:8081" }
      - { name: ROUTE_TOKEN_FILE, value: /var/run/secrets/gateway/token }
```

The token is a projected one for the audience `serviceAccounts.audience` of the chart, `api-gateway`. The pod needs the label `vilna.io/egress-gateway-control: "true"`, or the network policies of the platform keep it away from the management API.

```json
{
  "host": "users.example",
  "routes": [
    { "methods": ["GET"], "pathPattern": "/api/users/{id}", "service": "users", "upstream": "users", "ratePolicies": ["standard"] }
  ]
}
```

- A route has the form of `PUT /api/route-configurations/{host}`. It may name its upstream and its rate policies, as above, in place of `upstreamId` and `ratePolicyIds`. The upstream has to exist and to belong to the service; the file never holds an address.
- An unknown field and a route of another service are refused before the first request.
- A `PUT` replaces the whole set of a host. The command sends the routes of other services back as it read them, with `If-Match`, so they do not change. When another service wrote in between, it reads the set again.
- A route registrar has no `iam:route:anonymous`. It gets 403 for an audit-only route and for an anonymous one that its [reviewed routes](#the-reviewed-routes-of-a-service) do not list.
- A connection that fails is tried again for 200 seconds, so a late network of the pod is no error.
- To take a service off a host, run the command with `"routes": []`. A service that moves to another host does this for the old one first.

| Exit | Meaning |
| --- | --- |
| 0 | The entry has the `target_service` and the `host`. `registered the routes`: every gateway pod confirmed the new set (`Iam-Propagation: complete`). `nothing to change in the routes`: the set was stored before this run, and nothing was written |
| 1 | The API refused a request, which is never repeated, or gave no usable answer for 200 seconds, or not every gateway pod confirmed the new set |
| 2 | A variable or the route file is invalid |

After `the gateway did not confirm` the routes are stored. A new run then finds nothing to change and exits with 0, because the API has no proof for a set that it did not just write. So a second pod of the same Job hides this failure. The Job of the library chart starts up to two more, which it needs for a pod that never got its token; `backoffLimit: 0` would be stricter, and the command itself already tries for 200 seconds. If the gateway may be behind, an administrator looks at `GET /api/policy-status` ([Inspect policy propagation](#inspect-policy-propagation)).

When such a caller is refused:

| Answer | Check |
| --- | --- |
| 401 | The projected token has the audience of `serviceAccounts.audience` in the chart, it belongs to a running pod, and the account is on the allow-list with the right namespace. |
| 403 | The bootstrap Job ran after the account was added. A route registrar may write routes of its own service only, on the hosts and paths of its reviewed entry; the audit record says `route_review.denied` when that is the reason. |
| 409 | The set conflicts with a route of the host, or another service wrote at the same moment. In the second case run the Job again. |
| 503 | `iam-control` cannot reach the API server or may not create a token review. Nobody is admitted in the meantime. Traffic through the gateway is not affected. |

### The seeded IAM upstream and routes

With the optional `--iam-host <host>`, the run that creates the first administrator also seeds, after the administrator and under the same advisory lock, the entries that make IAM's management API reachable through the gateway on `<host>`. Each entry is a change of its own: its write, its event, its `upstream/<name>` or `route/<id>` state record in the outbox of the same transaction, and one audit record with the actor `system:bootstrap`. Every entry belongs to the catalogue service `iam`, enforces its decisions and is a `system` entry, which the API refuses to change or delete with 409 `system_entry` (GraphQL `CONFLICT`), audited as a rejected attempt.

| Entry | Configuration |
| --- | --- |
| Upstream `iam-control` | namespace `IAM_NAMESPACE` (default `iam`; the chart sets the namespace of the release), Service `iam-control`, port 8081, protocol `http1`, `catalogService` `iam`, `forwardCredentials` true. |
| Route `/api/{rest:*}` | `GET`, `HEAD`, `POST`, `PUT`, `PATCH` and `DELETE`: the REST management paths under `/api`; body limit 1 MiB. |
| Route `POST /api/graphql` | flagged `graphql`; body limit 6 MiB. |
| Routes `POST /api/openapi-specs` and `POST /api/graphql-specs` | the specification uploads; body limit 6 MiB. |

All routes forward to `iam-control` with a request timeout of 30 s and an idle timeout of 60 s and retry nothing. The seed only inserts what is absent and never changes an existing upstream or route, so a break-glass re-run (below) leaves the entries as they are. Without `--iam-host` the seed is skipped and the command says so. A run that finds another permanent administrator exits 1 before it writes anything, so it seeds nothing either: use the repair for that case. A repeat for the permanent administrator exits 0, restores any key the role lacks and seeds what is absent.

`service iam-bootstrap --repair-routes --iam-host <host>` restores the seeded upstream and routes to their seeded state, whether or not an administrator exists, under the same advisory lock: an absent entry is inserted again and an entry whose configuration differs is updated to the seeded one, each as a revocation-class change audited as `system:bootstrap`. Run it after a failed seed, after a route was deleted or changed directly in the database, and without `--iam-host` it exits 2.

The platform refuses every change that would leave it without an active global administrator: revoking the last active global assignment of `iam-platform-admin`, or giving it an earlier expiry than it has, answers `409` with the problem type `/problems/last-administrator` over REST and the code `LAST_ADMINISTRATOR` over GraphQL, changes nothing and appends an audit record with the outcome `rejected` and the reason `last_administrator`. An expired assignment counts as no administrator.

### Break-glass procedure

When every administrator has lost access (all of them expired, or the identities are gone from the User service), the operator creates a new first administrator without any API call:

1. Check that no permanent global assignment of `iam-platform-admin` exists, for example in the access log or with `SELECT * FROM iam_user_roles WHERE revoked_at IS NULL` joined to `iam_roles` on `name = 'iam-platform-admin'`; the command exits 1 while another subject holds one. An assignment with an expiry does not stop it, even before it expires.
2. Run the `iam-bootstrap` Job with `--admin-user <uuid>` of a person who is entitled to administer the platform, in the production environment, with the ticket that authorizes it. The command reuses the existing role and restores any key it lacks. If the person has an assignment that expired or will expire, it becomes permanent.
3. Read the audit log: the record with the actor `system:bootstrap` and the action `iam.bootstrap` is the evidence of the procedure; attach it to the ticket. It shows the expiry before and after when an assignment became permanent.
4. The new administrator assigns the roles of the other administrators through the API. Do not edit the tables by hand.

The Schemathesis credential target `make schemathesis-iam` bootstraps the service principal `schemathesis` with `--admin-service schemathesis` in the isolated load-test environment before it runs; against a service you started yourself (`SCHEMATHESIS_URL` set) run the command there first.

Every IAM operation of the OpenAPI document lists the problem responses 400, 401, 403, 413, 415, 422 and `default` with the `application/problem+json` media type and the `Problem` schema, so that Schemathesis and Spectral check the same contract. Unknown fields in a request body or query string are refused with 400 or 422 problem documents that name the offending field of the operation alone; no message names an operation of another service or tells whether one exists.

### Refused IAM requests

Every REST operation of IAM requires a valid bearer token (`401` otherwise, and nothing is audited) and the keys of its row in the rule table of the application layer: its catalogue key (`rest:iam:POST /api/roles`), except the decision API (`/api/access-validations`, its batch form and `/api/token-resolutions`), which requires the reserved key `iam:validate:*` and no catalogue key. A caller that lacks a key receives `403` with a problem document, and so does a request for an operation that has no row in the table. The refusal is offered, without waiting, to a per-replica buffer, and the rejected-attempt writer appends the buffered records to the audit log in one batch at most twice a second: the log holds a record with the outcome `rejected` and the reason `forbidden` (`operation_unlisted` for an operation without a row), whose summary reads `attempts=<n>`. Identical refusals of one actor, action and reason are summarised: the first one is appended at the next flush, the others within 60 seconds are appended together as one record with their count when the window ends. The end-to-end steps "... within one second" assert the first record within that second: they read the log every 50 ms and give up one second after the step starts (story 3.2 of #23; before, they read for about 3 seconds). A refusal that was not appended, because the database was unreachable, stays in the buffer for the next flush; a replica that stops flushes once more. When the policy of the caller cannot be read, the request fails closed with `500` and nothing is audited.

The same rule protects IAM's GraphQL fields (Story 6.12). The `IamAuthorizationExtension` of the schema reads the operation of every request before it runs and collects the IAM root fields it selects (`Query.roles`, `Mutation.createRole` and the others of the GraphQL rule table). A document that selects none behaves as in the template and needs no token. A document that selects any IAM field needs a valid bearer token (`UNAUTHENTICATED` otherwise, nothing audited) and, for every IAM field, the catalogue key `gql:iam:{coordinate}` (`validateAccess`, `validateAccessBatch` and `resolveToken` require `iam:validate:*` instead); a caller that lacks one receives `FORBIDDEN` before any field runs, even when the document also selects example fields, and the refusal is offered to the audit log under the same action name as the REST operation (`role.list`, `role.create`, `access.validate`).

### Escalation guards over reserved keys

A custom role may grant a reserved `iam:` key (FR-24), and the escalation guard of FR-25 decides who may hand it out. Adding a reserved key to a role or removing one from it (`PUT /api/roles/{id}/permissions`, mutation `setRolePermissions`), creating, changing or revoking an assignment of a role that grants one (`POST`, `PATCH` and `DELETE /api/user-roles`, mutations `assignUserRole`, `updateUserRole` and `revokeUserRole`) and deleting such a role, which revokes its assignments (`DELETE /api/roles/{id}`, single or bulk), each need, at global scope, `iam:grant:iam` (or `iam:grant:*`) and the reserved key itself. A reserved wildcard counts only where `ReservedPermission::covers` defines it: `iam:grant:*` and `iam:validate:*` cover the key of any one service, `iam:spec:*` and `iam:route:*` the key of any one service except `iam`; `iam:route:*` does not cover `iam:route:anonymous`, and the key of one service never covers the wildcard. An administrator that holds `iam:grant:iam` but not `iam:upstream:credentials` therefore cannot put that key into a role or assign a role that grants it. The refusal is a `403` problem document (`FORBIDDEN` on GraphQL), offered to the rejected-attempt buffer with the reason `escalation.denied`. The bootstrapped `iam-platform-admin` role holds every reserved key, so its holders are not affected.

## Anonymous routes and the User service reference configuration

A route flagged `anonymous` is served without a token (FR-63), so that the public endpoints of User service work through the gateway: signing in, refreshing tokens, resetting a password and registering. The pipeline treats such a route as follows.

- The request is not authenticated and not authorized: the token, valid or not, is never read, and no key is checked. A request without a token and one with an invalid token are both forwarded, and the invalid token reaches the upstream unchanged when the upstream has `forwardCredentials` true.
- Every `X-IAM-*`, `Forwarded` and `X-Forwarded-*` header that the client sent is removed, and no principal header (`X-IAM-Subject`, `X-IAM-Subject-Kind`, `X-IAM-Session`, `X-IAM-Policy-Version`) is set, because the request has no principal. `X-Forwarded-For` carries the client address.
- Everything else stays: the freshness fence (a proof older than `FRESHNESS_HARD_BOUND` is 503 `iam_stale`, exactly as on a protected route), the body limit of the route (413 above it) and the rate limits that count by address or route (429 `rate_limited`; Story 12.2 proves them on anonymous routes).
- The decision is read from the snapshot of the request, so a route that a newer version makes protected needs a token again on every pod that has applied that version: a request without one is 401.

Only a holder of `iam:route:anonymous` can make a route anonymous or change one that is (the route configuration refuses the whole set otherwise), and clearing `anonymous` is a revocation-class change.

Only a holder of `iam:upstream:credentials` can create an upstream with `forwardCredentials` true or turn the flag on (403, recorded as a rejected attempt with the reason `forward_credentials_forbidden`); turning it off, or changing a tuning setting (timeouts, limits) of an upstream that already forwards, needs only the route key, while moving the destination (namespace, service name, port, protocol or catalogue service) of an upstream that forwards needs the credentials key too. A role that an earlier run of `iam-bootstrap` seeded does not hold the key: a re-run for the permanent administrator, or a break-glass run, replaces the grants of `iam-platform-admin` with the seeded ones. Every active holder gets the added keys, and each raises the privileged-role alert.

The routes of User service are `deploy/routes/test/user-service.json` and `deploy/routes/prod/user-service.json`, files for [`service route-register`](#register-the-routes-of-a-service). They differ in the host and in the origins only. The CRM may call every route with a CORS policy. The website (the apex and `www`) may call `POST /api/graphql` and nothing else, and that route allows no credentials: a browser sends the token in the `Authorization` header there, never the cookie. If the website switches the tracing of Sentry on, the `headers` of its CORS policy need `sentry-trace` and `baggage` first, or the browser blocks its calls. Each holds the 36 routes that User service generates from its API, as [user-service#656](https://github.com/VilnaCRM-Org/user-service/pull/656) registers them (compared on 2026-12-28), and `GET /version.json`. These operations are anonymous at the gateway, all others need a token and a role there:

| Route | Methods |
| --- | --- |
| `/api/graphql` | `POST`; User service checks the token of each operation itself |
| `/api/health`, `/version.json` | `GET` |
| `/api/oauth/token`, `/api/token` | `POST` |
| `/api/passkeys/signin/options`, `/api/passkeys/signin/complete` | `POST` |
| `/api/passkeys/signup/options`, `/api/passkeys/signup/complete` | `POST` |
| `/api/reset-password`, `/api/reset-password/confirm` | `POST` |
| `/api/signin`, `/api/signin/2fa` | `POST` |
| `/api/signout` | `POST`; User service checks the token |
| `/api/users` | `POST` (registration) |
| `/api/users/confirm` | `PATCH` |
| `/api/users/{id}/avatar` | `POST`, `DELETE`; User service checks the token, the owner and the session |

A route without a CORS policy is one that no script of the CRM calls: a navigation, a picture or a probe (see [CORS preflights and cross-site cookie requests](#cors-preflights-and-cross-site-cookie-requests)). Social sign-in is not anonymous in the list of User service, so it does not work through the gateway yet ([decision 3](platform.md#decisions-of-the-owner)).

The upstream forwards the credentials of the caller, because User service checks the session itself. The bootstrap Job declares it from the reviewed list ([ADR 0032](adr/0032-forwarding-client-credentials-needs-its-own-grant-key.md)). To see the difference before anything is written, send the set with `?dryRun=true` and the `If-Match` header of `GET /api/route-configurations/{host}`. The e2e scenario "The reference route configuration of User service validates in a dry run" does this with the file of prod.

## Migration notes for issue #23

Story 4.1 of issue #23 changes the management API contract in ways that break existing clients, so the contract version `API_VERSION` (`info.version` of `.github/openapi-spec/spec.yaml`) moves from `1.0.0` to `2.0.0`. Check each change before rolling the release out, and send route configurations with `?dryRun=true` first. The body of that request is the list `routes` of the file, with the id of the upstream in place of its name.

| Change | Before | After | What operators and clients must do |
| --- | --- | --- | --- |
| A malformed identifier in a path, such as `GET /api/routes/not-a-uuid` | 422 problem | 400 problem, as the `OpenAPI` contract documents and as the template resource answers | Treat 400 as the answer to a malformed path identifier; a client that branched on 422 for it must branch on 400. |
| A new or changed CORS origin of a route | exact `http://` or `https://` origin | exact `https://` origin only; a plain `http://` origin is 422 naming `cors.origins` (`routes[<index>].cors.origins` in a route configuration) | Move every `http://` origin to `https://` before you change the route's `cors` policy. A stored `http://` origin is kept while the policy stays unchanged: a `PATCH` without `cors`, and a route configuration that re-declares the stored policy for the same methods and path pattern, are accepted ([CORS preflights and cross-site cookie requests](#cors-preflights-and-cross-site-cookie-requests)). |
| `bodyLimitBytes` of a GraphQL route that omits it (REST, GraphQL and route configurations) | 1,048,576 (1 MiB) | 65,536 (64 KiB); the `OpenAPI` schema no longer states `default: 1048576`, because the default depends on the route kind (1,048,576 for any other route) | Before re-applying a route configuration, or creating or updating a GraphQL route, set `bodyLimitBytes` explicitly on every GraphQL route that needs more than 64 KiB. `GET /api/route-configurations/{host}` returns the stored limit of every route, so a configuration read back and re-applied keeps it. |

## Migration notes for issue #29

- With `APP_ENV=prod` the outbox relay leads only when `POD_IP` names the address that PostgreSQL sees. The chart sets it. A compose deployment gives the container a fixed address and sets `POD_IP` in its environment file. Without it no policy change reaches a gateway.
- With `APP_ENV=prod` the gateway still refuses to start without a certificate pair. `GATEWAY_PLAIN_HTTP=true` is the one exception, for a gateway behind an edge that ends TLS; the chart sets it and listens on 8080.
- With `APP_ENV=prod` and `GATEWAY_PROXY_PROTOCOL=true` the gateway starts only with `GATEWAY_PROXY_TRUSTED_CIDRS`, the networks of the load balancer.
- An altered `after` cursor of the access decisions is refused with 400 and no longer with 422.
- A credential that cannot be checked, because the revocation state cannot be read, is refused with 503 and no longer with 500.
- `service iam-bootstrap` for the subject that is the administrator already exits 0 and no longer 1. It restores missing keys of the role and, with `--iam-host`, seeds the absent routes. For another subject it still exits 1.
- The health check covers no message queue any more. The service, the compose files and the tests read no `AWS_*` variable; remove `AWS_REGION` and the AWS credentials from the environment file of a deployment.
- The `Makefile`, some files of `crates/shared/infrastructure/` and of the infrastructure crate of the health check, two skills, the dev container and a few documents of the template are in `.templatesyncignore` now, because a sync would bring LocalStack and the AWS load runner back. Take the entries out once rust-service-template has dropped both; until then bring its other changes to these files over by hand. Protected files that PC-1 and PC-6 change (`tests/CLI/bats/`, `make/tool-versions.mk`, `.claude/settings.json`, `scripts/check-invariants.sh`) are still synchronised: refuse the hunks of a sync that undo those two changes. The manifests of the two infrastructure crates are synchronised too, because a test wants the sync to own them: refuse the hunks that bring the AWS crates back.

## CORS preflights and cross-site cookie requests

The gateway is the only edge for the CRM single-page application (FR-89), so it answers CORS preflights and refuses cross-site requests that ride on the session cookie. Both rules read the `cors` policy of the matched route (exact `https` origins, methods, headers, `allowCredentials`, `maxAgeSeconds`); IAM refuses a new or changed plain `http` origin with 422 naming `cors.origins` (`routes[<index>].cors.origins` in a route configuration) on every create, update and route configuration apply. A route stored, or a `route/<id>` state record logged, with an exact `http` origin before that rule still loads and is still enforced as stored. An update that leaves the route's `cors` policy unchanged (a `PATCH` without `cors`, or one that repeats the stored policy) and a route configuration that declares the stored policy unchanged for the same methods and path pattern keep the `http` origin; a write that adds an origin or changes the policy must list only `https` origins.

- A preflight is an `OPTIONS` request with `Origin` and `Access-Control-Request-Method`. It is matched on the host and the path for the requested method and answered before authentication, so it carries no token and never reaches the upstream. When the origin, the method and every requested header are in the policy the answer is 204 with `Access-Control-Allow-Origin` (the exact origin), `Access-Control-Allow-Methods`, `Access-Control-Allow-Headers`, `Access-Control-Allow-Credentials: true` (when the policy allows credentials) and `Access-Control-Max-Age`. Otherwise, and for a route without a `cors` policy, the answer is 403 `cors_rejected`. A preflight for a path without a route is 404.
- Every other response to an allowed origin, the gateway's own refusals included, carries `Access-Control-Allow-Origin` with the exact origin, never `*`, and `Vary: Origin`; it replaces any such header of the upstream.
- The CSRF rule runs right after authentication. An unsafe method (anything but `GET`, `HEAD` and `OPTIONS`) or a WebSocket upgrade authenticated by the `__Host-auth_token` cookie needs an `Origin`, or a `Referer` when `Origin` is absent, that equals the origin of the request itself (`https` and the `Host` it was sent to) or is listed in the allowed origins of a route whose policy allows credentials; otherwise the answer is 403 `csrf_rejected` and nothing is forwarded. A request authenticated by `Authorization: Bearer`, and any request that has no cookie token, is exempt.

The CSRF rule is one layer, not the only one: the gateway depends on User service setting `SameSite` (`Lax` or `Strict`) on the `__Host-auth_token` cookie when it issues it, so that a browser does not send the cookie on cross-site sub-requests in the first place. Check the attribute of the cookie after every change of User service's session handling; the gateway cannot set it, because it forwards the cookie unchanged.

The [routes of User service](#anonymous-routes-and-the-user-service-reference-configuration) allow credentials from the origin of the CRM on every route with a CORS policy but one: `POST /api/graphql` allows none. A page that calls GraphQL must send the token in the `Authorization` header, because a write there with the cookie from the origin of the CRM or the website gets 403 `csrf_rejected`.

## Test traffic

A request with a token in `x-vilna-shadow` goes to the new version of a service, and the QA agents mark theirs with a token in `x-vilna-synthetic` ([ADR 0042](adr/0042-test-traffic-in-the-gateway.md)). Off, and with a wrong token, the answer is 403. The file of `GATEWAY_TEST_TRAFFIC_FILE`, in the chart `testTraffic`:

```json
{
  "tokens": {
    "verify-shadow": { "current": "<digest>", "previous": "" },
    "qa-agents-shadow": { "current": "<digest>" },
    "qa-agents-synthetic": { "current": "<digest>" }
  },
  "syntheticAccounts": { "user-service": ["user:<uuid>"] }
}
```

The digest of a token, from a file that only you can read:

```bash
sha256sum < verify-shadow.token
```

The file must not end with a line break. Never write the token itself into the values: Git would keep it.

To rotate a token, move `current` to `previous`, put the new digest into `current`, and empty `previous` after 24 hours. The pods take the change over without a restart, about a minute after Argo CD has written it. To revoke a token at once, remove its digest.

Between two releases the Service `<name>-canary` may select the running version. So a test compares the version that answered with the one it wants to test.

The metrics of the gateway and its rate limits count test traffic like any other.

List only accounts that belong to the synthetic tenant and to no other: the gateway cannot see the tenant of a record.

| Answer | Meaning |
| --- | --- |
| 403 `test_token_rejected` | The token is wrong, of the other class or given twice, or the file is missing or broken. For the last, the log says `the test traffic file cannot be used` |
| 403 `synthetic_tenant_required` | A write of the QA agents with an account that is not in the list of this service, without an account, to IAM, on a federated route or through a GraphQL socket. The log says `a write of the QA agents outside a synthetic tenant was refused` with the service |
| 502 with a shadow token | The service has no `<name>-canary` with a ready pod, or the request is a GraphQL socket or needs the federation router |

## Health-probe runbook

`GET /api/health` answers `204` with an empty body when every probe succeeds. Otherwise it answers `500` with a problem document of type `/problems/dependency-unavailable`. Its `failures` member holds one entry per failing dependency, and `detail` joins the messages with a semicolon and a space. The messages are fixed and identical in every environment. The underlying cause is never returned: it is a log line `health probe failed` at `WARN` with the fields `dependency`, `error.kind` and `error` (the whole error chain, scrubbed, outermost first, joined by a colon and a space, for example `probe failed: dispatch failure: <reason>`), and it carries the request id of the probe request.

`GET /ping` is the liveness check. It touches no dependency, so a dependency outage never restarts a healthy process. Use `/ping` for container and process liveness and `/api/health` for readiness behind a load balancer.

All probes run concurrently and each has a deadline of `HEALTH_PROBE_TIMEOUT` (default 3 seconds). A probe that hangs counts as failed: its `error.kind` is `timeout` and its `error` is `probe timed out after 3s`. The adapters have shorter limits of their own (database pool acquisition 2 seconds, Kafka connection and request timeouts), so a refused connection reports its real cause and the outer deadline only catches a dependency that hangs.

To see the cause, filter the log for the probe line:

```sh
docker compose logs app | jq -c 'select(.message == "health probe failed")'
```

### `Database is not available`

Wire identifier: `dependency` is `database`. The probe runs `SELECT 1` on the connection pool.

Likely causes:

- the database is stopped, restarting or unreachable from the service (network, firewall, wrong host or port);
- `DATABASE_URL` is wrong, or the credentials were rotated;
- the pool is exhausted: every connection is busy for longer than `DATABASE_ACQUIRE_TIMEOUT` (default 2 seconds), which is a capacity problem rather than an outage;
- the database accepts connections but the statement exceeds `DATABASE_STATEMENT_TIMEOUT`.

Checks:

1. Read `error.kind` and `error` of the `health probe failed` line with `dependency` equal to `database`.
2. From the same network as the service, connect with `psql` using the host, port and user of `DATABASE_URL`. Never paste the URL into a ticket: it contains the password.
3. Compare `DATABASE_MAX_CONNECTIONS` with the database's connection limit and with the number of running instances.
4. Look for long-running or locked statements in `pg_stat_activity`.
5. After the database is back, the pool reconnects by itself (the pool is lazy); no restart is needed.

### `Cache is not working`

Wire identifier: `dependency` is `cache`. The probe stores the key `health_check` with the value `ok` and a 60-second lifetime through the `Cache` port, reads it back and compares.

Likely causes:

- the shipped adapter is the in-process `MokaCache`, which cannot be unreachable, so a failure means the write or the comparison failed: look at `error` for a cache error or a value mismatch;
- after a service replaced the adapter with an external one (see `docs/extension-seams.md`): the cache server is down, refuses the credentials or is slower than the probe deadline.

Checks:

1. Read `error.kind` and `error` of the `health probe failed` line with `dependency` equal to `cache`.
2. For an external cache, connect to it from the service's network with its own client and run a write and a read.
3. Check that the adapter's connection and operation timeouts are below `HEALTH_PROBE_TIMEOUT`; configuration validation enforces this for the shipped settings, and a new adapter must keep the rule.

No response of the service depends on cache content, so this failure reports a degraded dependency but loses no data.

### Kafka is not part of readiness

`/api/health` does not ask Kafka: a write only goes to the outbox, so an outage of the brokers delays policy changes and takes no pod of `iam-control` out of rotation ([ADR 0006](adr/0006-health-and-liveness.md)). Watch `outbox_oldest_unpublished_seconds` and follow [IamPolicyStateStale](alerts.md#iampolicystatestale). The gateways are different: they follow the state topic, and without it each one refuses requests once its proof is older than `FRESHNESS_HARD_BOUND` ([ADR 0024](adr/0024-freshness-contract.md)).

The outbox relay judges the state topic before it publishes and again at intervals. It asks the cluster for the settings of `POLICY_TOPIC` (`DescribeConfigs`), its partitions and replicas (`DescribeTopics`) and, under `KAFKA_CONFIG_GATES=enforce` and `single-broker`, the ACLs of the topic (`DescribeAcls`) and `allow.everyone.if.no.acl.found`. The verdict passes when `cleanup.policy` is `compact`, `unclean.leader.election.enable` is `false`, `min.insync.replicas` is 2, the replication factor is 3, the topic has exactly one partition, `message.timestamp.type` is `LogAppendTime`, only `User:iam-control` may write the topic and the cluster does not allow everyone when no ACL is found. `allow.everyone.if.no.acl.found` is read from every broker (`DescribeConfigs` per broker id) and the verdict fails when any broker reports a value other than `false`. When a broker does not return it (the usual case, see ADR 0026), the negative probe decides: an authenticated principal without an ACL on the topic (`KAFKA_PROBE_SASL_USERNAME` and `KAFKA_PROBE_SASL_PASSWORD` under `SASL_SSL`) must be refused with `TOPIC_AUTHORIZATION_FAILED` or `CLUSTER_AUTHORIZATION_FAILED`; the verdict then names the fallback as the source of the check. A network error, a failed login or any other failure is never a refusal, and without probe credentials under `SASL_SSL` the probe is not checked and the gate fails closed ("not checked") unless every broker reported `false`. `KAFKA_CONFIG_GATES=single-broker` is the level of a platform that runs one Kafka broker (the test cluster): it requires replication factor 1 and `min.insync.replicas` 1 and keeps every other rule and every ACL check above ([ADR 0037](adr/0037-single-broker-kafka-gate-level.md)); a production platform with three brokers keeps `enforce`. `KAFKA_CONFIG_GATES=relaxed` (`dev` and `test` only) accepts any replication factor and any `min.insync.replicas` of at least 1, skips the ACL checks and logs a warning that names the relaxed gate on every check.

While the verdict fails, the relay publishes nothing and the line `the Kafka topic configuration breaks a rule` names each offending setting. Checks:

1. Read the `violations` of that line. Without one, look for a connection or login error of the relay: `KAFKA_BOOTSTRAP_SERVERS`, `KAFKA_SASL_USERNAME`, `KAFKA_SASL_PASSWORD`, `KAFKA_CA_FILE`.
2. In development run `docker compose ps` and check that `kafka` is healthy and that `kafka-topics` completed.
3. Describe the topic with the Kafka tools of the broker image and compare each setting with the list above.

### Several failures at once

When more than one probe fails, `detail` lists all messages in registration order (database, cache, access log store) and `failures` holds one entry for each. Work through each section above independently. A body that contains the message of a healthy dependency is a defect; report it.

### Starting without dependencies

`serve` does not wait for Kafka or for the access log store. With one of them down, `/ping` answers at once. Without the log store `/api/health` answers with the problem document within `HEALTH_PROBE_TIMEOUT` and names it. This is the intended behaviour, not a failure of the service.

The database is different: before it listens, `serve` registers IAM's own specifications in the catalogue (the operations of its OpenAPI document tagged `iam` and its own GraphQL operations, as actor `system:startup`) under a PostgreSQL advisory lock, so of several instances that start together one registers and the others find the active version. A second start of the same build changes nothing; a new IAM contract is activated beside the older active versions, so no grant is orphaned. With the database unreachable or not migrated, `serve` writes one `serve failed` entry and exits with status 1 without listening: restart it after `make migrate` or when the database is back. After the start the pool is lazy again, and a later database outage is reported by `/api/health` as before.

Singleton tasks (a task that exactly one replica may run at a time, such as the outbox relay of a later story) run inside `service serve`; there is no separate worker mode, and a subcommand that does not exist is rejected with exit status 2. Every replica runs the loop of each singleton task. A batch opens a transaction with `pg_try_advisory_xact_lock(<task constant>)`: the replica that gets the lock leads the batch, records the run in `iam_task_state` and commits, and the others skip the batch and retry at the task's next interval, which is at most 10 seconds. The lock ends with the transaction, so a leader that dies or whose connection is terminated rolls its batch back, and another replica leads the next batch within one interval. On SIGTERM a batch in flight commits or rolls back within `SHUTDOWN_GRACE_PERIOD`; a batch that outlives it is aborted and rolled back.

The maintenance task (`PolicyMaintenance`, story 7.8) is a singleton task of `service serve`. Every `MAINTENANCE_INTERVAL` (default 10 minutes) the replica that leads the batch runs one pass, and the others skip it; a replica polls at the shorter of the interval and 10 seconds, and a poll that finds the last committed pass younger than the interval ends without running anything and without recording a run in `iam_task_state`. A pass does four things, in this order. It purges the grants that stayed orphaned for more than `ORPHANED_GRANT_RETENTION` (default 90 days; at most 1 000 grants per pass, the rest go with the next pass): one change per role through the unit of work, which removes the grants, writes `iam.role_permissions.changed`, takes the next policy version and appends one audit record `role.orphaned_grant.purged` of the actor `system:maintenance` for each purged grant; a role that changed while the pass ran keeps its grants until the next pass. It removes idempotency records and change receipts created more than 24 hours ago and the ids of consumed User service events processed more than 7 days ago. It never removes session revocations or cut-offs, which leave only through the tombstones of a later story, and it reconciles no cache: drift detection is the anti-entropy task of Story 7.7. Last it publishes the head of the audit chain as the outbox event `iam.security_audit.anchored` (`seq` and the hex `hash` of the newest audit record, actor `system:maintenance`), so that the audit history can be verified from outside IAM by comparing a chain head with its anchor. A pass that fails is logged as `singleton batch rolled back` and retried at the next poll; what it already committed stays, because every purge is a transaction of its own.

The revocation tombstone emitter (`RevocationTombstoneEmitter`, story 13.6) is a second singleton task of `service serve`, fenced by the advisory lock `7010` and run every `MAINTENANCE_INTERVAL`. A run reads at most 500 session revocations and user cut-offs whose stored `prune_after` lies strictly before the time of the controlled `Clock`, oldest first, and commits one versioned transaction that deletes their rows, so that each `revocation/session/<sid>` and `revocation/user/<uid>` state record becomes a null tombstone under the next policy version, with one audit record `revocation.tombstoned` of the actor `system:maintenance` for each; a cut-off that was moved after it was read keeps its row, and the rest of an over-full backlog goes with the next run. The `prune_after` of a record is fixed when it is written, so lowering `MAX_TOKEN_LIFETIME` later never brings a tombstone forward. The global cut-off is never tombstoned. Gateway pods never prune revocation state by their own clock: an entry leaves a pod only when its tombstone is applied.

The outbox relay (`OutboxRelay`, story 7.4) is the singleton task that publishes the outbox to Kafka. Its leadership is sticky (story 1.2 of #23): a replica first takes the relay lease, the session-level advisory lock `7005` held by a connection of its own (`pg_try_advisory_lock`, taken from the application pool and detached from it), and keeps it across batches until that connection ends; only the holder of the lease opens batches, each still under the transaction-level lock `7004`, and every batch checks in `pg_locks`, inside its own transaction, that the backend of the lease connection still holds the lease. A quiet leader therefore keeps `relay_epoch`, its `LISTEN` connection and its anti-entropy baseline, and the other replicas skip every batch. The lease passes to another replica only when the connection of the holder ends: a stopped or killed pod closes it at once, and the lease connection sets `tcp_keepalives_idle` 10 s, `tcp_keepalives_interval` 5 s and `tcp_keepalives_count` 3, so a host that vanished without closing it frees the lease after about 25 seconds; a batch of the old holder that still runs makes the new holder skip until it ends. A replica gives the lease up when its loop stops (a graceful shutdown hands the relay over at once) and after 50 failed or rolled back batches in a row (`MAX_FAILED_BATCHES`), so a replica that cannot reach the broker or whose pool is exhausted does not keep the relay from a healthy one. Each replica holds one connection for the lease outside `DATABASE_MAX_CONNECTIONS`; do not set `idle_session_timeout` for the IAM role, which would end the lease of a quiet leader. During a rolling upgrade from a release without the lease, the old replicas still take only the batch lock, so the epoch can still move until every replica runs the new release. The leader publishes up to 500 unpublished rows in `(policy_version, seq)` order: state rows to partition 0 of `POLICY_TOPIC`, event rows to `EVENTS_TOPIC` keyed by the aggregate id, through the transactional producer `iam-relay` (`KAFKA_TRANSACTION_TIMEOUT`, 1 to 10 seconds) with the headers `iam-version`, `iam-seq`, `iam-count`, `iam-digest-after`, `iam-op`, `iam-schema`, `iam-log-epoch` and `iam-relay-epoch`. A row is marked published, with its offset, only after its transaction committed; while the broker is down the rows stay unpublished and are sent again. A replica that starts to lead increments `iam_policy_epoch.relay_epoch`, in the transaction that also reads the latest state of every key, and publishes that state again under the new epoch, which fences the transactional producer of the previous leader; a replica whose epoch is no longer the current one cannot mark a row. A takeover whose republication failed (a broker that did not answer, an incomplete acknowledgement, or a producer session of this replica that a later leader fenced) is finished by the next batch under the same epoch while the epoch is still its own, so the epoch rises once per change of leader; only an epoch moved by another relay starts a new takeover. `crates/service/tests/integration/relay_lease.rs` runs two relays over one database and the compose broker: the epoch does not move while the leader keeps the lease, and after the leader stops the other replica bumps it once, the stale producer is fenced, its late marks are refused, and every row reaches the topic once per epoch. The relay publishes nothing and logs `the Kafka topics are misconfigured: nothing is published` while the configuration verdict of the topics fails (the state topic must have exactly one partition). It wakes on the `LISTEN iam_outbox` connection of `DATABASE_LISTEN_URL`, which only the leader holds, or every 100 ms. Two tasks run beside the batches while the replica leads (story 1.3 of #23), so neither holds back a batch: the inspection of the topic configuration (a new Kafka connection, `DescribeConfigs` and `Metadata`) renews the verdict every 2.5 seconds, half of the 5 seconds a batch trusts it for, and a batch inspects the cluster itself only when no verdict is that recent (its first batch, or a late inspection); the cleanup deletes the rows published more than 7 days ago once a minute, at most 5,000 rows per statement, oldest first, through the partial index `iam_outbox_published_at_idx` (migration `20261201001018`, built and dropped with `CONCURRENTLY` outside a transaction, `-- no-transaction`, so writes to `iam_outbox` never wait for it; a build that fails leaves an invalid index, which is dropped with `DROP INDEX CONCURRENTLY iam_outbox_published_at_idx` before `service migrate` runs again). `crates/service/tests/integration/relay_upkeep.rs` publishes a row committed during a 0.5-second inspection or a 1.5-second cleanup chunk at the next batch, and asserts every batch below 300 ms.

## Anti-entropy alerts

The `AntiEntropyChecker` task of `iam-control` (Story 7.7) compares the state topic `POLICY_TOPIC` with PostgreSQL. Every `ANTI_ENTROPY_HEAD_INTERVAL` it republishes a record that was lost or that a zombie relay left lower than the PostgreSQL version, by clearing the publication marks of its outbox row so the relay sends it again; every `ANTI_ENTROPY_FULL_INTERVAL` it rebuilds the state from the whole topic and compares the digest with the newest `__head` and with PostgreSQL. A repair is counted in `anti_entropy_repairs_total`. What the task cannot repair is an alert: an `error` line `anti-entropy alert: follow the runbook in docs/operations.md` with the fields `alert`, `runbook` and `metric`, and the same counter. The `runbook` field names the section below that applies.

### topic-ahead

The `runbook` field is `topic-ahead`: the newest `__head` of the state topic carries a version above the PostgreSQL version, so something other than the relay of this database wrote the topic (a restored database, a test producer or another environment). The task holds the relay: it publishes nothing while the alert stands, so no record is appended to a log that already diverged, and logs `the state topic is ahead of PostgreSQL, or no anti-entropy check has completed since this replica took leadership: nothing is published`. The hold is shared state, not memory of one replica: every committed check writes it to `iam_task_state` (the row `anti-entropy.topic-ahead` exists while the topic is ahead), and the relay reads it in every leader batch, so the task and the relay may run on different replicas. A relay that took leadership also publishes nothing until a check of the task has completed since. It does not wait for the period of `ANTI_ENTROPY_HEAD_INTERVAL` for that check: the first batch of a leadership (and the first one after every later takeover) asks the task of the same replica for a check, which then runs at once whatever the age of the last one, so a cold start publishes within the time of one check. The request only brings the check forward; the topic is still never appended to while it is ahead of PostgreSQL. If the task leads on another replica, that replica checks at its next poll, within `ANTI_ENTROPY_HEAD_INTERVAL`. A database that is dropped or restored under a running service leaves the topic ahead for good (the case above), so the isolated load-test environment stops the service while `scripts/setup-load-test-db.sh` replaces the database and empties the state topic.

Checks:

1. Read the `alert` field: it names the topic version and the PostgreSQL version.
2. Find out why the database is behind: a restore from a backup, a failover to a replica that lagged, or a topic shared with another environment.
3. If the database lost committed versions, restore it from the most recent consistent state and run the [resync](#resync-the-policy-state) (Story 7.10), which republishes the full state as a new log epoch with versions above the highest `__head` of the topic.
4. If the topic belongs to another environment, point `POLICY_TOPIC` at the right topic and restart the replicas.

The hold ends by itself at the next head check that finds the topic no longer ahead.

### resync

The `runbook` field is `resync`: a digest mismatch, a loss older than the 7-day outbox retention, an unreadable record, or a topic that stays behind PostgreSQL with nothing left to publish. The task cannot repair these from the outbox. Run the [resync](#resync-the-policy-state) of Story 7.10 (`POST /api/policy-resyncs` or the GraphQL mutation `resyncPolicy`), which republishes the complete current policy as a new log epoch, and check that the next shadow bootstrap raises no alert.

## Resync the policy state

A resync republishes the complete current policy as a new log epoch (Story 7.10). It repairs the state topic `POLICY_TOPIC` after an incident without touching a gateway pod by hand, and it is the only operator action on the topic: there is no cache flush, so `POST /api/authorization-cache/flushes` and the mutation `flushAuthorizationCache` do not exist. A pod that bootstraps or reseeks reads the topic again and rebuilds its state from it.

When to resync:

- the anti-entropy task raised the `resync` alert: a digest mismatch, a loss older than the 7-day outbox retention, an unreadable record, or a topic that stays behind PostgreSQL with nothing left to publish (see [Anti-entropy alerts](#anti-entropy-alerts));
- the topic was deleted, recreated or compacted by hand, or restored from a backup that lags the database. After it was deleted or restored, replace every gateway pod too ([below](#after-the-topic-was-deleted-or-restored));
- PostgreSQL was restored and the `topic-ahead` alert stands: restore the database first, then resync, so the new versions continue above the highest `__head` of the topic.

Do not resync to refresh one pod or to apply a change that is already committed: committed changes reach the topic through the outbox relay on their own.

How to resync:

1. Call `POST /api/policy-resyncs` with `{"reason": "<why>"}` or the GraphQL mutation `resyncPolicy(input: {reason: "<why>"})`. The caller needs the reserved key `iam:policy:resync`, and `reason` is required (one line of 1 to 500 characters; a missing or blank reason is refused with 422, `VALIDATION_FAILED`). Send an `Idempotency-Key` (`idempotencyKey` in GraphQL) so that a retry returns the original operation and starts no second resync.
2. The answer is 202 with the bulk operation (`kind` `resync`) and its `Location`. In one transaction the handler moved `iam_policy_epoch.log_epoch` on, raised the policy version above both the stored version and the highest `__head` version of the topic (read through the bounded reads of `KrafkaPolicyLogTail`), stored the pending operation and wrote the audit record `policy.resync` and the event `iam.policy.resynced` (`logEpoch`, `fromVersion`, `toVersion`, `reason`, `bulkOperationId`).
3. The `BulkOperationRunner` then publishes the unchanged state of every entity (roles, subjects, upstreams, routes, rate policies, trusted documents, the active supergraph with its chunks, the catalogue of every service and the revocations that are not pruned yet) under the new log epoch, at most `BULK_CHUNK_ENTITIES` entities per policy version and `BULK_MAX_RECORDS_PER_SECOND` records per second. Follow `GET /api/bulk-operations/{id}` until `status` is `completed`; `firstVersion` is above the previous topic maximum, and every later chunk continues above it. A chunk writes no entity, so the policy digest does not change from one chunk to the next. The digest that the transaction of step 2 stores in the `__head` record and in `iam_policy_epoch.digest` is recomputed from the tables, from exactly the state that the chunks publish (a catalogue manifest embeds the global catalogue epoch, so its payload can differ from the one the topic held), and it includes the revocation records, so a pod that bootstraps after the resync verifies its digest against the head.
4. Check that the next shadow bootstrap of the anti-entropy task raises no alert. The records of the previous epoch stay on the topic until compaction removes them; the shadow bootstrap and a pod take the highest version of every key.

Notes:

- A change that commits while the resync runs is published under the new epoch by its own transaction. A resync of a policy that is changing fast, or during which sessions are revoked or pruned, can miss an entity that moved in the order of the listing between two chunks; the anti-entropy task republishes such a key, or run the resync again.
- A resync is refused with 409 when the policy holds no entity, when the log epoch changed while it started, and when the highest version of the topic is at the end of the range of a policy version.
- Revocation records (`revocation/...`) are republished with the policy, so a topic that was lost gets them back. Their tombstones come from the prune task, not from the resync.

### After the topic was deleted or restored

A gateway pod accepts no proof from a topic that is shorter than the one it has read (the watermark rule of [ADR 0024](adr/0024-freshness-contract.md)), because it cannot tell a new topic from an old copy that lacks revocations. So it answers 503 `iam_stale` and logs `the watermark went back`, also after the resync. A new pod has read nothing and trusts what it finds.

1. Create the topic again, empty and with its settings. Never put an old copy of it in place: a copy is consistent with its own `__head`, so a pod that starts before the resync would accept it and let sessions in that were revoked after the copy was made. If a copy was restored already, delete that topic and create an empty one.
2. Replace the gateway pods: `kubectl -n api-gateway delete pod --selector app.kubernetes.io/name=iam-gateway`. The old pods serve nobody any more, so there is nothing to keep for them. The new ones start with an empty policy from the empty topic, so they have no route and refuse every request.
3. Run the resync and wait until it is `completed`. It publishes the policy and the revocations, and the pods serve again when all of it has arrived. When a pod still logs `the digest at version ... is ..., the head carries ...` a minute after that, a session was revoked or a record was pruned between two chunks: run the resync again.
4. Run `scripts/drill/kafka-restore-check.sh`: every pod is at the committed version and fresh. Check that a token of a revoked session gets 401.

The [state drill](#the-state-drill) does this every quarter.

## Revoke sessions and cut off tokens

A security officer who holds `iam:revoke:sessions` revokes the sessions of a user with `POST /api/session-revocations` or the GraphQL mutation `revokeSessions`, and one who holds `iam:revoke:global` sets the global cut-off with `POST /api/global-token-cutoffs` or `setGlobalTokenCutoff` (Story 13.1). Both are audited, and each commits in one versioned transaction its revocation rows with `source = operator` and the revoker, the state records `revocation/session/<sid>`, `revocation/user/<uid>` or `revocation/global`, the event `iam.session.revoked`, `iam.user_tokens.cut_off` or `iam.global_tokens.cut_off`, and the audit record. Once a gateway pod applied that policy version it refuses the tokens.

- A list of `sessionIds` revokes those sessions. An empty or missing list sets the cut-off of the user instead: tokens of the user issued at or before the commit time plus 2 seconds are refused, and a token issued after it is accepted.
- The global cut-off refuses every token issued at or before the commit time plus 2 seconds. A cut-off never moves back.
- A revocation record is kept until its prune instant: the later of the revocation time and the cut-off instant, plus the longest `MAX_TOKEN_LIFETIME` ever configured, plus 120 seconds of clock-skew allowance and a 60-second margin. The longest lifetime is kept in the single-row table `iam_token_lifetime_floor` and is raised at startup when the configured `MAX_TOKEN_LIFETIME` is higher; lowering the setting later does not shorten how long records are kept.
- A repeated `Idempotency-Key` with the same body within 24 hours returns the original result and writes no second record.

## User service events

When `USER_EVENTS_TOPIC` is set, every `iam-control` replica consumes it as a member of the group `USER_EVENTS_CONSUMER_GROUP` and applies the session and user events of the User service (Story 13.5, FR-18, ADR 0025): `user.session.revoked` records the session as revoked, `user.all_sessions_revoked` and `user.refresh_token_theft_detected` set the cut-off of the user to the time of the event plus `JWT_CLOCK_SKEW`, and `user.deleted` sets the same cut-off and revokes every assignment of the user. Each event commits one policy version with the source `user-service` on its revocation rows, an audit record of the actor `system:user-service` and the event `iam.session.revoked`, `iam.user_tokens.cut_off` or `iam.user_role.revoked`. Without `USER_EVENTS_TOPIC` no consumer starts and the 900-second token lifetime is the only bound on a session that the User service ended.

- The consumer is idempotent by event id in `iam_inbound_events` and commits the Kafka position only after the PostgreSQL commit. `applied` is an event that changed the revocation state, `ignored` a well-formed event of another type, and `dead_letter` a record that is neither envelope, lacks a field its type needs or has an `occurredAt` that is not an RFC 3339 time, or a revocation that the handler refused for good (an invalid value, a refusal of the domain, or a PostgreSQL refusal of SQLSTATE class 22, `23502` or `23514`, the log line `a user event was refused and was skipped`). A connection, pool or timeout failure is never a dead letter: it is tried again. An `occurredAt` more than 300 seconds (the constant `FUTURE_TOLERANCE`) ahead of the clock of `iam-control` is not a dead letter: the revocation is applied with `occurredAt` clamped to now plus 300 seconds, so clock skew of the producer never drops a revocation, and the warning `a user event claims a time beyond the tolerance` with the metric `user_events_future_clamped_total` names its event id.
- Metric events: `user_events_consumer_lag_seconds` (how old an event is when it is applied; the alert is above 2 seconds and the page above 10), `user_events_dead_letters_total` (a record that could not be decoded or a revocation that the handler refused for good, logged at error level with the topic, the partition and the offset of the record, never its payload), `user_events_future_clamped_total` (a warning for a revocation whose `occurredAt` was clamped to now plus 300 seconds and applied) and `revocation_propagation_seconds` (the time from the commit to the end of the Sync-Fence of the version, by status). The consumer never waits for the fence, so a slow gateway pod shows up there and not in the lag.
- Evidence: the decoding of both envelopes and the redelivery of records that were not committed are tested in `crates/authorization/iam/infrastructure/tests/integration/user_event_source.rs`. The end-to-end behaviour (a record of the topic applied by the consumer, published by the relay and refused with 401 by two in-process gateways, the cut-off with the skew, the deletion of a user, no consumer without the topic, and a restart between the PostgreSQL commit and the offset commit) is tested in `crates/service/tests/integration/user_events.rs`, which prints the time from the acknowledgement of the event to its enforcement next to the 1-second target of NFR-19; `crates/service/tests/integration/user_events/latency.rs` measures p50 and p99 over 100 events one at a time and a burst of 30 and asserts both p99 values below 1 second (the budget per stage is in [Latency budget of a revocation event](#latency-budget-of-a-revocation-event-nfr-19)). The manual-assignment fallback is not built because capability 8 of ADR 0026 passed.
- A dead letter is skipped for good (it is recorded in `iam_inbound_events` with outcome `dead_letter` and its reason). Read the record at the offset of the log line with a console consumer, correct the producer, and apply the revocation by hand with the operator API (`POST /api/session-revocations`) when it matters.
- A consumer that cannot apply a record (the database is away) tries it again after a pause and commits nothing until it is applied, so no revocation is skipped; the lag grows meanwhile.

### Latency budget of a revocation event (NFR-19)

NFR-19 asks for a p99 of at most 1 second from the acknowledgement of a User service revocation event to its enforcement on every healthy gateway pod. The stages, in order, with the wait each can add and where the setting lives:

| Stage | What bounds it | Typical cost |
| --- | --- | --- |
| Consume | The poll returns on the first record (`fetch.min.bytes` 1; the 500 ms poll timeout only ends an idle poll), and a polled batch is applied at once. No idle wait. | a few ms |
| Apply | One PostgreSQL transaction per polled batch (at most 50 events, one savepoint each, in log order): the revocation records, the audit record, the announcing event and the idempotency record of every event; the offset is committed once per polled batch, after the commit. | one commit per batch (before the batch: 10 to 70 ms per event) |
| Relay | The commit notifies `iam_outbox`, which wakes the relay at once; its marks read `relay_epoch` from the row of `iam_relay_epoch` (story 1.4 of #23), so they never wait for a consumer batch that holds the row of `iam_policy_epoch` (only a takeover, which increments `iam_policy_epoch.relay_epoch` and lets the trigger `iam_policy_epoch_copy_relay_epoch` copy it, still waits for that batch); a producer retry backs off from `KAFKA_RETRY_DELAY` (20 ms, doubling to 1 s); without a notification it polls every `POLL_INTERVAL` (100 ms). The anti-entropy hold (`ANTI_ENTROPY_HEAD_INTERVAL`, 5 s) only delays a relay that has just taken the lease or finds the topic ahead; it is not in the steady path. | a few ms, 100 ms at most |
| Topic | One Kafka append and its acknowledgement. | a few ms |
| Gateway tail | `fetch.max.wait.ms` is `KAFKA_FETCH_MAX_WAIT` (100 ms) with `fetch.min.bytes` 1, so a fetch returns when the record exists; the wait only bounds an idle fetch. | a few ms, 100 ms at most |
| Snapshot | The apply thread applies the batch and the builder publishes at most every `PUBLISH_INTERVAL` (5 ms); a version held back by that interval is published when it falls due, because the thread waits for its next command only until then (story 1.4 of #23; before, it waited for its next `RECLAIM_INTERVAL` tick of 50 ms). `DERIVED_STATE_CHECK_INTERVAL` is a consistency check, not a publish delay. | 0 to 5 ms |

The idle waits at their defaults add up to about 205 ms in the worst case (100 + 100 + 5; the 50 ms tick of the apply thread no longer delays a publication), and `crates/service/tests/integration/user_events/latency.rs` asserts that they stay at or below half of the budget. Nothing in the path polls on a 1 second interval, so a slow event is a slow stage, not a timer.

- Measured on the compose stack by `the_p99_from_acknowledgement_to_enforcement_stays_below_one_second` (production consumer, relay and two in-process pods, time from the broker acknowledgement of each event to the first 401 on both pods): one event at a time (100 events) p50 46 to 120 ms and p99 150 to 200 ms; a burst of 30 events produced back to back p50 170 to 500 ms and p99 250 to 620 ms (five runs; the p99 of 30 samples is the slowest event). The test asserts both p99 values below 1 second and that every event was applied once (one `iam_inbound_events` row, one revoked session and one outbox row each, no dead letter). The spread is the load of a shared host.
- The consumer applies a polled batch (at most 50 events, so that the savepoints stay below the 64 subtransaction ids that a PostgreSQL backend caches, `PGPROC_MAX_CACHED_SUBXIDS`) in one PostgreSQL transaction, in log order, with a savepoint per event: an event that the database refuses for good (SQLSTATE class 22, `23502`, `23514`) rolls back only itself and is recorded as a dead letter, a redelivered event finds its `iam_inbound_events` row and changes nothing, and the policy versions are taken in log order inside the transaction. The session revocations and cut-offs of one user share a batch, since they read no state of the user and their writes apply in log order; a `user.deleted` event is a barrier: it never shares a batch with an earlier event about its user, and no later event about that user shares its batch (that event is applied in the next batch, at once), since a deletion reads assignments that the batch has not committed yet. The roles that the deletions of a batch read are read once per batch. A burst of 100 session events about one user therefore takes two transactions, not 100, which the integration test `a_burst_of_session_events_about_one_user_commits_in_a_few_transactions_in_event_order` asserts (at most 3). A batch holds the `iam_policy_epoch` and audit chain-head locks until it commits, so concurrent administrative writes wait for at most one batch. The apply stage therefore costs one commit per poll instead of 10 to 70 ms per event, and the old limit of about 25 events per second no longer comes from it. A burst of 100 events produced back to back measured p50 0.6 to 2.1 s and p99 1.0 to 2.7 s before the optimizations of #23, and p50 57 to 81 ms and p99 71 to 156 ms after them (five runs of the compose test at commit `baa0ac7`, [Performance baselines (issue #23)](#performance-baselines-issue-23)), so a sustained burst of that size is bound by the stages after the consumer (the relay publishes and the pods apply one policy version per event), which the compose test does not measure stage by stage; read `outbox_oldest_unpublished_seconds` and `revocation_propagation_seconds` to find the slow one before raising the burst of the test.
- The first event after an idle period took 1.9 to 2.7 s before #23. The compose test `latency.rs` has an idle shape (`a_revocation_after_an_idle_period_is_enforced_within_the_budget`) that ages the pool out on purpose: it starts the pipeline with a connection lifetime of 1 second instead of 30 minutes (`PostgresSettings::max_lifetime`, set by the test only), and after five warm revocations the pipeline stays without a record for 4 seconds, more than three lifetimes and many times `POLL_INTERVAL` plus `KAFKA_FETCH_MAX_WAIT`, three times on one rig (three idle trials, each its own idle after which the connections aged out again). The test asserts in every trial that connections of the pool were replaced during the idle, so the expiry did happen, and that the next revocation reaches the 401 on both pods below `NFR_19_TEST_BUDGET`; FR-9 bounds the cost of the idle as the median of the three trials, which may exceed the median of the five warm revocations by at most 100 ms (`FR_9_IDLE_EXPIRY_BUDGET`). The median, not each trial, is held to that budget because FR-9 is about the cost of the expiry, not about the scheduling of the host: beside other tests on a CI runner one trial added 102 ms with no connection opened on its path, while an expiry the pool did not pay for in the background costs every trial and still moves the median. The latency tests of `latency.rs` run with no other test beside them (`.config/nextest.toml`, test group `user-events-latency` with `threads-required = 'num-test-threads'` in every profile). The Kafka clients cannot be aged out the same way, since their idle settings are not part of the public settings of the Kafka adapter and the broker is shared, so the long idle was also measured on the QA stack by the baseline run of story 3.1: one revocation after 5, 10 and 15 minutes of idle reached the 401 on both gateways 45 to 55 ms after it was sent ([Performance baselines (issue #23)](#performance-baselines-issue-23)). Story 1.5 of #23 removed the idle expiries that could add to it: the PostgreSQL pools keep an idle connection until its 30-minute lifetime ends instead of closing it after 10 minutes (`connect_lazy`, whose idle timeout is the lifetime), and they pay for the expiry of a connection in the background (FR-9 of #23). A quiet pool keeps a warm floor of 6 connections open (`WARM_CONNECTIONS` of `crates/shared/infrastructure/src/persistence.rs`, always at least one fewer than `DATABASE_MAX_CONNECTIONS`): the connections the revocation path holds at once after a quiet period (the consumer's apply transaction, and the relay's batch transaction with one query of the batch beside it), the polls of the singleton tasks beside them, and the floor connection that is being renewed. The idle shape of `latency.rs` (pool lifetime 1 s, eight runs per value) still opened a connection on the path with a floor of 3, 4 and 5 in 8, 2 and 1 of the runs, and in none with 6. sqlx opens the replacement of a closed floor connection in the background, and closes a connection above the floor that stayed idle for a whole lifetime without replacing it. In steady state a replica therefore holds 6 connections of its application pool when quiet (`DATABASE_MAX_CONNECTIONS` minus one when that is lower) and up to `DATABASE_MAX_CONNECTIONS` under load, plus the lease and `LISTEN` connections of the relay; budget the server's `max_connections` for the upper bound. The floor stays below the maximum on purpose (audit of #23): during a database outage every closed connection starts a background task that reopens the floor and holds a permit of the pool while it backs off between failed attempts (up to 60 s). With the floor equal to the maximum (commit `4c9171a`) those tasks held every permit, so after the database came back the pool answered `PoolTimedOut` for 16 to 37 s and then every replica reopened all its connections at once; with the floor below the maximum the other permits stay free and the first caller opens its connection as soon as the database answers (`a_pool_whose_connections_closed_during_an_outage_serves_callers_once_the_database_is_back` of `crates/shared/infrastructure/tests/integration/persistence.rs`). A connection that reached its 30-minute lifetime is closed when it goes back to the pool, and only while no other retirement is still being replaced (until the replacement is open, at most `DATABASE_ACQUIRE_TIMEOUT` and half a lifetime); the others stay in use and retire at a later return, so connections opened together do not retire together. A connection that stayed idle for a whole lifetime is closed by the reaper of sqlx, which reopens the warm floor one connection at a time: it opens the replacement of a floor connection before it closes the next one. The replacements of one pass of the reaper must be open before its next pass, one lifetime later; a pass that runs past it closes the remaining expired connections without replacing them until the next pass. A pass opens a few connections in milliseconds, so the 30-minute lifetime never lets that happen, but a test lifetime of a few hundred milliseconds on a loaded runner did, and the renewal test of `persistence.rs` therefore sets its lifetime to four times the renewal pass it measures on the host. The first event after a long idle therefore finds an idle connection for each connection it holds, and does not pay for a new connection, its SCRAM authentication and its prepared statements. Before, the pools kept a warm floor of one connection and sqlx closed every expired connection at its return: a quiet pool shrank to the connections of the tasks that kept polling (the relay holds two), connections opened together retired together, and the first revocation after the idle, whose consumer transaction, relay batch transaction and relay queries run beside the other singleton tasks, opened connections itself; that added 200 to 430 ms on the CI runner, where a debug build opens a connection in 60 to 130 ms or more. `crates/shared/infrastructure/tests/integration/persistence.rs` asserts that a quiet pool whose connections reached their lifetime serves three connections at once from its idle ones, that it shrinks to its warm floor and renews the floor one connection at a time, and that connections that reached their lifetime together retire one at a time; the idle shape of `latency.rs` prints the stages of the revocation after the idle and the connections opened while it ran (with the warm floor of 6: none after the acknowledgement in eight runs alone and in ten runs beside the other user events, relay and outbox tests with `-j 4` on a loaded host, against one to five in every run with the floor of one; a connection opened before the acknowledgement is the background renewal of the floor). The pool is still opened lazily, by the first query and the first replacement, so the service still starts while the database is down. Every Kafka client of `iam-control` and of the gateway keeps its broker connections and the metadata of its topics while idle (`connections_max_idle` and `metadata_topic_cache_ttl` off, where the defaults were 9 and 5 minutes). A broker still closes a connection that saw no request for its own `connections.max.idle.ms` (10 minutes by default); the client then opens a new one on the next request, which costs that request one reconnect (a TCP connect and, on the SASL listener, the TLS and SCRAM handshakes); the 15-minute idle run of the QA stack, which outlasts that limit, still reached the 401 within 55 ms. The sticky relay lease of story 1.2 removes the other candidate on two replicas, a takeover with its producer registration. The consumer still waits 1 second after a failed poll (`RETRY_DELAY` of `crates/service/src/bootstrap/user_events.rs`); if the QA run finds `user events could not be polled` after an idle period, that path is the next one to shorten.
- The 6.5 s steady and 18 s burst values of T32 on kind include the load tool and the console producer (their start-up, the batching of the producer and the polling of the checker), which are outside the path above; the stages above measured in the compose test sum to well under a second for single events. A kind run that stays above 1 s for single events points at a stage that this table does not explain: read `user_events_consumer_lag_seconds` (consume and apply), `outbox_oldest_unpublished_seconds` (relay) and `revocation_propagation_seconds` (the whole path) to find it.

## Inspect policy propagation

An operator finds where a policy change is stuck with `GET /api/policy-status` or the GraphQL query `policyStatus`, and waits for a published version with `GET /api/policy-versions/{version}/propagation` or `policyVersionPropagation(policyVersion)` (Story 13.7). Both are authorized by their catalogue keys, `policy_status.read` and `policy_version_propagation.read`.

- `committedVersion` is the version of the system of record. `publishedVersion` and `publishedOffset` are the newest version whose `__head` record Kafka acknowledged and its offset in the state topic; a committed version above the published one means the outbox relay is behind, and `outboxAgeMs` is the age of the oldest outbox row that Kafka did not acknowledge (0 when every row is published).
- `userEventsConsumerLagMs` is how far the consumer of the User service events is behind; it is 0 while no consumer is configured. `logEpoch` is the epoch of the policy log.
- `pods` has one entry per gateway pod of the pod list with the `appliedVersion` and the `proofAgeMs` that the pod reports on `/internal/freshness`. A pod that runs no gateway container, has no address or does not answer within 2 seconds reports both as null.
- The status is 503 when the Kafka metadata or the pod list cannot be read: a status with a missing part would look healthy.
- The propagation wait counts as a write in `propagated` mode does: `complete` once every gateway pod enforces the version, `bounded` with `podsAcknowledged` and `podsTimedOut` when `FRESHNESS_HARD_BOUND` plus `SYNC_FENCE_MARGIN` passed first. A version that is not published yet is 422 (`VALIDATION_FAILED` in GraphQL), and a pod list that cannot be read is 503.

## Write modes of revocation-class writes

Every write that removes a right runs in `propagated` mode unless the request names `Prefer: wait=published` over REST or `consistency: PUBLISHED` over GraphQL, so that no revocation returns while a gateway pod can still allow the removed right (Story 13.8, FR-75). The response then carries `Iam-Propagation: complete` (GraphQL status `COMPLETE`) with `Iam-Propagation-Pods-Acknowledged`, or `bounded` when `FRESHNESS_HARD_BOUND` plus `SYNC_FENCE_MARGIN` passed with a pod that did not answer.

- The writes that default to `propagated`: a grant replacement that removes at least one key, an assignment expiry that is newly set or shortened, a revoked assignment, a role deletion, an activation or a retirement of a specification version that orphans grants, a route update that clears `anonymous` or moves `enforcement` from `audit` to `enforce`, a deleted route, an applied route configuration whose diff does any of these, `revokeSessions` and `setGlobalTokenCutoff`.
- Every other write defaults to `published`: a grant replacement that only adds keys, a route update that sets `anonymous`, and an expiry that is extended or cleared.
- A role deletion above `BULK_CHUNK_ENTITIES` assignments stays a `202` bulk operation. The runner fences each chunk with Sync-Fence before it commits the next one, and the bulk operation reports the outcome of its last fenced chunk in `propagation` (`status`, `policyVersion`, `podsAcknowledged`, `podsTimedOut`). `propagation` is null while no chunk is fenced and for an operation that only adds grants.

## IAM runbooks

Story 15.5 (NFR-14, NFR-28, NFR-30). The runbooks below cover the failures that the design of the IAM planes can meet. Each one names its symptom, the metric or alert that shows it ([Metrics](#metrics) lists every metric), the steps and the check that confirms recovery. The shell commands assume the chart in the namespace `api-gateway`; on the compose world replace `kubectl` with `docker compose`. Every figure in this section is a target or an estimate: the first measurement runs belong to Stories 16.7 and 16.8 and have not happened, so no figure here is a measured value. [Availability, recovery and alert targets](#availability-recovery-and-alert-targets) lists each figure with its label and how it is measured.

In test the namespace is `api-gateway-test`. Both workloads are Argo Rollouts, so the commands need the plugin `kubectl argo rollouts`.

- [A state topic ahead of PostgreSQL](#a-state-topic-ahead-of-postgresql)
- [Rebootstrap of a fleet or of one pod](#rebootstrap-of-a-fleet-or-of-one-pod)
- [Valkey degraded](#valkey-degraded)
- [Loki down](#loki-down)
- [Planned JWT key rotation](#planned-jwt-key-rotation)
- [Emergency global cut-off](#emergency-global-cut-off)
- [Tuning `T_hard`](#tuning-t_hard)
- [User service consumer lag](#user-service-consumer-lag)
- [Availability, recovery and alert targets](#availability-recovery-and-alert-targets)

### A state topic ahead of PostgreSQL

Symptom: the log of `iam-control` shows the `topic-ahead` alert (see [Anti-entropy alerts](#anti-entropy-alerts)); administrative writes still commit and answer 202 with `committed_pending_propagation`, but nothing new reaches the gateways, and the gateways keep serving the last state they applied.

Metric or alert: the `anti_entropy_repairs_total` counter grows with the alert line `runbook=topic-ahead`; `outbox_oldest_unpublished_seconds` rises above 5 seconds (warn) and 30 seconds (page) while `relay_published_offset` does not advance, because the task holds the relay; every gateway keeps `policy_fresh` at 1.

Steps:

1. Stop the relay. The anti-entropy task already holds it while the alert stands, so no record is appended to a log that diverged; do not scale `iam-control` down, because the resync needs it. Stop whatever else writes the topic (a test producer, a second environment that shares `POLICY_TOPIC`, a restored database that still runs a relay) and confirm with `relay_published_offset` that the offset does not move.
2. Read the `alert` field: it names the topic version and the PostgreSQL version. Decide the cause: a restore from a backup, a failover to a lagging replica, or a shared topic. If the topic belongs to another environment, point `POLICY_TOPIC` at the right topic, restart the replicas and stop here.
3. If the database lost committed versions, restore it from the most recent consistent state first.
4. Resync to a new log epoch: `POST /api/policy-resyncs` with `{"reason": "<why>"}` (or the GraphQL mutation `resyncPolicy`) and an `Idempotency-Key`, as in [Resync the policy state](#resync-the-policy-state). The caller needs `iam:policy:resync`. The new epoch publishes the full state with versions above the highest `__head` of the topic.
5. Follow `GET /api/bulk-operations/{id}` until `status` is `completed`.

Recovery check: the `__head` digest of the topic equals the digest of PostgreSQL. In practice the shadow bootstrap of the anti-entropy task reads the topic from the start and reaches the PostgreSQL digest, the `topic-ahead` alert does not return at the next head check, `outbox_oldest_unpublished_seconds` is 0, `relay_published_offset` advances again, and every pod reports the same `policy_applied_version`, `policy_digest_info` and `policy_derived_hash_info` (`GET /api/policy-status` lists them per pod). The scenario `A resync leaves the outbox head digest equal to the policy epoch digest` of `features/iam_operations.feature` proves only that, after a resync, the `__head` row of the outbox in PostgreSQL carries the digest of the policy epoch row. No scenario yet creates a topic that is ahead of PostgreSQL or compares the digest read from the Kafka topic with the PostgreSQL digest, so the topic side of this check is unproven by an end-to-end scenario; follow the steps above against a real environment.

### Rebootstrap of a fleet or of one pod

Symptom: a gateway pod is unready (`/internal/ready` fails) or answers 503 `iam_stale`, after a log-level fault (a gap, a digest or derived-state mismatch, a lower log epoch), a node loss or a stuck apply thread. A pod rebootstraps by itself after a random delay of 0 to `FRESHNESS_READY_BOUND`; the steps below force it when it does not.

Metric or alert: `policy_fresh` is 0 with its `reason` for more than 30 seconds on a pod (page); `policy_applied_version` of the pod trails the fleet for longer than `FRESHNESS_HARD_BOUND`; `policy_digest_info` or `policy_derived_hash_info` differs between pods at one version for 1 minute; `policy_bootstrap_seconds` above 30 seconds (warn) after the restart.

A pod whose first bootstrap fails (a malformed record, a digest mismatch, an unreachable broker) does not stay not started for good: it keeps no snapshot, stays not ready and answers 503 (fail closed), and it retries the bootstrap with a bounded exponential backoff of 1 second, doubled after each failed attempt up to 30 seconds (fixed bounds, not configurable). Each failed attempt logs `the gateway bootstrap failed` and `the bootstrap failed; the pod stays not ready and tries again after the delay` with the failure count and the delay in milliseconds. Once the topic is repaired (a resync, or the removal of the faulty record by the repair procedure) the next attempt succeeds and the pod becomes ready without a restart.

Steps for one pod:

1. Read the pod with `GET /api/policy-status` and the log of the pod for the fence reason. A fence that names a digest or log fault points at the topic: run [A state topic ahead of PostgreSQL](#a-state-topic-ahead-of-postgresql) or the [resync](#resync-the-policy-state) first, because a restarted pod would read the same faulty log.
2. Replace the pod: `kubectl -n api-gateway delete pod <pod>`, or evict it with `kubectl drain` when the PodDisruptionBudget must protect the fleet (a PodDisruptionBudget limits evictions only, not a direct delete, so never delete several pods at once). The Rollout starts a replacement, which bootstraps from the state topic with the principal `iam-gateway-bootstrap`, whose consumer quota is a third of the leader egress budget.
3. Wait for the replacement to become ready.

Steps for the fleet:

1. Make sure the topic is healthy (no `topic-ahead` or `resync` alert, `outbox_oldest_unpublished_seconds` is 0).
2. Run `kubectl argo rollouts -n api-gateway restart iam-gateway`. It replaces the pods one after the other within the PodDisruptionBudget. Watch the progress with `kubectl argo rollouts -n api-gateway get rollout iam-gateway`. Never delete every gateway pod at once: a fleet that is cold at the same moment answers 503 until the first pod finishes its bootstrap.

Recovery check: the replaced pods are ready, `policy_fresh` is 1 on every pod, `policy_proof_age_seconds` stays below half of `FRESHNESS_HARD_BOUND`, all pods report one `policy_applied_version` with one `policy_digest_info` and one `policy_derived_hash_info`, and `policy_bootstrap_seconds` of each new pod is below 30 seconds (an estimate pending Story 16.7).

### Gateway unready because of its router sidecar

This applies to compose. The chart runs no router yet, so no pod of the clusters can meet it.

Symptom: a gateway pod whose own conditions hold (fresh, bootstrapped, its supergraph file written) stays unready, and `/internal/ready` or `/internal/startup` on the probe listener answers 503 with the detail `the federation router is not ready`, while `/ping` answers 200 (Story 5.7 of issue #27, FR-32). With `GATEWAY_ROUTER_URL` set, both probes also require the router sidecar to answer `GET` of `GATEWAY_ROUTER_READY_PATH` (default: the router's `GET /readiness`) with 2xx over the loopback within 500 ms. The gateway asks the router at most once a second whatever the probe rate: an answer stands for a second and the probes that arrive during a check share it, so a router that recovers is seen within 2 seconds, and a fast probe rate never loads the router. Startup passes for good once the router was ready; readiness follows it. `/ping` never asks the router, so an unready router never restarts the gateway. Without `GATEWAY_ROUTER_URL` the probes are as before. In compose the healthcheck of `iam-gateway` is `["/app/service", "healthcheck", "--mode", "gateway", "--probe", "ready"]`, which follows `/internal/ready`; the router image has no shell, so this healthcheck is the gate of both containers. `IAM_GATEWAY_HEALTHCHECK_PROBE=live` makes it request `/ping` instead, for a stack without a control plane, where the gateway has no snapshot and is never ready (the gateway end-to-end job); an empty `IAM_GATEWAY_ROUTER_URL` names no router, so readiness needs only a fresh snapshot and federated requests answer 502 (the gateway load-test job, until Story 6.2 adds the router to its stack).

Causes: Hive Router answers `GET /readiness` 503 until it has loaded a supergraph, so a router that still reads the placeholder of `federation-supergraph-init` or a gateway whose snapshot carries no supergraph yet, keeps the pod out of the load balancer; a router that is not running, crashed or listens elsewhere than `GATEWAY_ROUTER_URL` refuses the connection; a router that takes more than 500 ms to answer fails the check.

Steps: read the router's log (`docker compose --profile gateway logs federation-router`) for `supergraph loaded successfully` or a supergraph error; check that `iam_gateway_supergraph_info` carries a hash and `iam_gateway_supergraph_file_writes_total{outcome="failed"}` does not grow; check that `GATEWAY_ROUTER_READY_PATH` names the readiness route and not the liveness route `GET /health`, which answers 200 before a supergraph is loaded.

Recovery check: `/internal/ready` answers 200 within 2 seconds of the router answering 2xx.

### Valkey degraded

Symptom: rate-limited routes may admit less than their global limit, because the pods fall back to the conservative local limiter (`limit / N_ready` per pod, or the full limit per pod for a policy with `fallback = full`). Authorization is unchanged and the limiter never answers 503.

Metric or alert: `rate_limit_store_degraded` grows for 5 minutes (warn); `rate_limit_store_latency_seconds` has a p99 above 5 ms for 10 minutes; the gateway log shows the breaker opening after five consecutive failed or timed-out calls (`RATE_LIMIT_STORE_TIMEOUT`, `RATE_LIMIT_BREAKER_OPEN_DURATION`). `RATE_LIMIT_STORE_TIMEOUT` does not have to cover opening a connection: a pod without one opens it apart from the calls, one attempt at a time with a limit of 5 seconds, and keeps it for the later calls. The calls until then are counted locally, so degraded decisions after a start or a failover are expected: on a busy pod five of them open the breaker, and exact counting begins with its probe after `RATE_LIMIT_BREAKER_OPEN_DURATION`.

Steps:

1. Confirm the symptom is Valkey and not the gateway: `rate_limit_store_latency_seconds` by `outcome` and the state of the Valkey primary and its Sentinels.
2. Check that `RATE_LIMIT_STORE_URL` names the Sentinel group and that the `url` key of the Secret `iam-valkey` carries the current Valkey password in the form `redis+sentinel://:<password>@host:26379,host:26379/iam`, or on the VilnaCRM clusters the TLS form of [helm-chart.md](helm-chart.md#secrets) (the Sentinels and the servers share the password, so the gateway authenticates to both with it). A failover of the primary loses recent counters (replication is asynchronous), so a short over-admission after a failover is expected and not an incident.
3. Restore the primary: wait for the Sentinel failover, or restart the failed Valkey pod. Do not restart gateway pods: the breaker closes by itself after `RATE_LIMIT_BREAKER_OPEN_DURATION` once a probe call succeeds.
4. Where a stricter limit hurts a sticky client for long, switch the policy to `fallback = full` through the management API of rate policies, and switch it back afterwards.

Recovery check: `rate_limit_store_degraded` stops growing, the p99 of `rate_limit_store_latency_seconds` is back below 5 ms, rate-limited routes answer 429 at the policy limit again, and the authorization decisions (`gateway_decisions_total` by `reason`) did not change during the incident.

### Loki down

Symptom: audit-or-deny is engaged. When the oldest audit record has waited in the audit lane for `ACCESS_LOG_AUDIT_MAX_PENDING`, requests that need an audit record are refused with 503 `audit_unavailable`; the ordinary access lane buffers on the node and may drop lines; the access-log queries of `iam-control` answer 503 or 504. Requests that do not need an audit record, and every authorization decision, are unaffected.

Metric or alert: `access_log_audit_pending` above zero for `ACCESS_LOG_AUDIT_MAX_PENDING` (page); `access_log_dropped_total` grows on the audit lane (page) or keeps growing on the ordinary lane (warn); `access_log_query_seconds` has a p99 above 2 seconds for 10 minutes.

Steps for a deployment with Loki, such as compose:

1. Check that Loki runs and that the addresses in `LOKI_PUSH_URL` and `LOKI_QUERY_URL` reach it.
2. Restore Loki. Do not restart the gateways: the audit lane flushes by itself when Loki accepts writes, and a restart would lose the pending records that Loki has not acknowledged.
3. Tell the callers of audit-required operations that they may retry: the 503 carries `Retry-After: 1`.
4. After recovery, list the dropped counts and decide whether the ordinary lane loss needs a note in the incident record. The audit lane loses no acknowledged record.

On the clusters the store is VictoriaLogs, `victoria-logs.logs.svc:9428`, and the log collector of the platform fills it from the output of the pods ([ADR 0038](adr/0038-victorialogs-as-the-access-log-store.md)). An outage of either engages no audit-or-deny: requests go on, and only the access-decision queries answer 503, and `iam-control` is not ready while the store does not answer. Check the pods and the volume in the namespace `logs`, and that the network policies still admit `iam-control` with the label `vilna.io/egress-logs` ([the platform list](platform-requests.md)). After an outage of the collector it catches up from the log files of the nodes: bring it back before the kubelet rotates them, and drain no node before that. During an outage of the store the collector queues 256 MiB for all programs of a node together and then drops new lines, so records can be missing for good; the archive still gets its short lines.

Recovery check: `access_log_audit_pending` returns to 0, `access_log_dropped_total` stops growing, audit-required requests no longer answer 503 `audit_unavailable`, and `GET /api/access-decisions` answers with the records that were written after the recovery.

### Planned JWT key rotation

Symptom: none; this is a planned change. User service starts signing with a new RS256 key, so every gateway pod and every `iam-control` replica must hold the new public key before the first token that it signs arrives.

Metric or alert: a token signed with a key that a pod does not hold is refused as unauthenticated (401), so watch the share of denials in `gateway_decisions_total` by `reason` during the change; the log line `reloaded the JWT public keys` with the number of keys shows each pod picking up the file.

Steps:

1. Add the new public key to the file behind `JWT_PUBLIC_KEYS_FILE` (1 to 3 PEM keys, newest last). On the clusters that is the value `jwt.publicKeys` of the chart, which a release writes into the ConfigMap `iam-jwt-public-keys`. Never remove the old key in this step.
2. Wait until every gateway pod and every `iam-control` replica logged `reloaded the JWT public keys` with the new count. The file watch reloads the set without a restart and keeps the last valid set when a reload fails, so a malformed file is an alert, not an outage; fix the file and wait again.
3. Ask the User service team to switch signing to the new key.
4. Wait the configured `MAX_TOKEN_LIFETIME` plus `JWT_CLOCK_SKEW` (960 seconds with the defaults of 900 and 30 seconds), counted from the moment User service switched signing, so that every token signed with the old key has expired even under the clock-skew tolerance of the verifier.
5. Remove the old key in the same place and wait for the reload log line on every pod. The identity memo flushes when the key set changes, so the removal takes effect at once.

Recovery check: the denial share of `gateway_decisions_total` is unchanged, every pod logged the reload with the final key count, and a token signed with the removed key is refused with 401.

### Emergency global cut-off

Symptom: a signing key leaked, or token theft is suspected on a scale that per-session revocation cannot cover.

Metric or alert: none by itself; the trigger is a security report. After the call, `revocation_propagation_seconds` shows how long the cut-off took (p99 above 1 second raises an alert) and `sync_fence_outcomes_total` shows the write ending `complete` or `bounded`.

Steps:

1. A security officer who holds `iam:revoke:global` calls `POST /api/global-token-cutoffs` (or the GraphQL mutation `setGlobalTokenCutoff`) with a reason and an `Idempotency-Key`. The write is revocation-class: it returns when every pod enforces it (`Iam-Propagation: complete`) or when the bound `FRESHNESS_HARD_BOUND` plus `SYNC_FENCE_MARGIN` passed (`bounded`). It does not wait for a Secret to propagate.
2. Every token issued at or before the commit time plus 2 seconds is now refused. A cut-off never moves back; users sign in again and get tokens that are accepted.
3. If the cause was a leaked signing key, run the [key rotation](#planned-jwt-key-rotation) afterwards and remove the leaked key in the same change; the cut-off alone does not stop a leaked key from signing new tokens.

Recovery check: the response shows `complete` (or `bounded` with the pods that timed out, which the [propagation](#inspect-policy-propagation) read lists), a token issued before the cut-off is refused on every pod, and a token issued after it is accepted.

### Tuning `T_hard`

`FRESHNESS_HARD_BOUND` (`T_hard`) is the maximum age of the freshness proof on which a pod may still allow. It is 15 seconds at the start. It may move to 5 seconds only after Story 16.8 measures a proof gap of at most 2 seconds with the Strimzi broker timings tuned; until that measurement exists, 5 seconds is a target and the value stays at 15 seconds.

Symptom of a bound that is too low: `policy_fresh` flaps to 0 and pods answer 503 `iam_stale` during a partition leader crash (about 11 to 12 seconds without a valid proof, an estimate). Symptom of a bound that is too high: a revocation can wait that long on a pod that lost its proof.

Metric or alert: `policy_proof_age_seconds` warns above half of `FRESHNESS_HARD_BOUND` and pages at it; `policy_fresh` is 0 for more than 30 seconds.

Steps: both workloads take the value from `freshnessHardBound` of the chart, so there is no second place to edit.

1. Change the value in Git. One sync of Argo CD rolls `iam-control` and `iam-gateway` together, in no fixed order. Sync-Fence waits for the larger of its own value and the highest `T_hard` that any gateway pod reported in the last 24 hours, plus `SYNC_FENCE_MARGIN`, so it covers a mixed fleet as far as the pods have answered it. It does not know the bound of a pod that never answered the running `iam-control`. Start the change when no revocation is pending. Make an urgent revocation at once all the same: it is published in any case, and only its answer `bounded` can come too early. For every write that returned `bounded` during the change, ask `GET /api/policy-versions/{version}/propagation` after it until the answer is `complete` ([Inspect policy propagation](#inspect-policy-propagation)).
2. Keep the other settings in range: `FRESHNESS_HARD_BOUND` is 3 to 30 seconds and above `FRESHNESS_READY_BOUND`, and `KAFKA_TRANSACTION_TIMEOUT` is below it in control mode; a value outside these rules stops the pod at startup with exit status 2 (`service check-config` names the variable).
3. Wait until both Rollouts are healthy: `kubectl argo rollouts -n api-gateway status iam-control`, then the same for `iam-gateway`.

Recovery check: every pod reports the new bound (`hardBoundMs` on `/internal/freshness`), `policy_fresh` is 1 on all pods, `policy_proof_age_seconds` stays below half of the new bound, and a write in `propagated` mode returns `complete` with the fence wait that the new bound implies.

### User service consumer lag

Symptom: sessions that User service logged out stay usable on upstreams without their own session check until the consumer catches up or the token expires (at most 900 seconds). Replicated revocations stay enforced, and new ones wait.

Metric or alert: `user_events_consumer_lag_seconds` above 2 seconds (alert) and above 10 seconds (page); `user_events_dead_letters_total` grows (page); `GET /api/policy-status` shows a growing `userEventsConsumerLagMs`.

Steps:

1. Check that `iam-control` runs and that PostgreSQL is reachable: a consumer that cannot apply a record retries after a pause and commits nothing, so the lag grows while the database is away. Fix the database first.
2. Check the broker and the topic `USER_EVENTS_TOPIC`, and the group `USER_EVENTS_CONSUMER_GROUP` for its lag per partition.
3. Check `user_events_dead_letters_total`: a dead letter is skipped for good, so it does not hold the lag. Read the record at the offset in the error log line, correct the producer, and apply the revocation by hand with `POST /api/session-revocations` when it matters (see [User service events](#user-service-events)).
4. If User service stopped publishing, the lag cannot recover from IAM's side: ask the User service team, and meanwhile revoke the sessions that matter through the operator API.

Recovery check: `user_events_consumer_lag_seconds` is back below 2 seconds, `userEventsConsumerLagMs` of the policy status is near 0, and no dead letter was added after the fix.

### Availability, recovery and alert targets

Every figure in this section is a target (a number that the operation commits to try to meet) or an estimate (a number derived from the design and not measured). None of them is a measured value: the benchmarks and fault runs of Stories 16.7 and 16.8 need an EKS cluster that does not exist yet, and until they run each estimate stays an estimate.

| Figure | Value | Label | How it is measured |
| --- | --- | --- | --- |
| Availability of the gateway | 99.95% per calendar month | target (NFR-14) | Synthetic checks in production: a probe that sends one authorized request through the public listener of the gateway and one anonymous request to `/ping`, every 10 seconds from outside the cluster; the month's share of successful probes. |
| Availability of the management API | 99.9% per calendar month | target (NFR-14) | Synthetic checks in production: a probe that calls `GET /api/policy-status` on `iam-control` with a service token, every 30 seconds from outside the cluster; the month's share of successful probes. |
| Recovery point of PostgreSQL (RPO) | at most 1 minute | target (NFR-28), with synchronous replication | A failover drill in production: the newest committed `policy_version` before the failure against the newest one after it; the difference in committed time is the RPO. |
| Recovery time objective of PostgreSQL | at most 15 minutes | target (NFR-28), with synchronous replication | A failover drill in production: the time from the failure to the first successful `GET /api/policy-status`. |
| Gateway pod bootstrap | 30 seconds | estimate until Story 16.7 | `policy_bootstrap_seconds` on a replaced pod. |
| Proof gap at a partition leader crash | 11 to 12 seconds | estimate until Story 16.8 | `policy_proof_age_seconds` maximum during a leader crash on the EKS Kafka cluster. |
| `T_hard` | 15 seconds now, 5 seconds later | target of 5 seconds, which Story 16.8 must justify | `policy_fresh` and `policy_proof_age_seconds` during the leader crash drill of Story 16.8. |
| Revocation propagation | p99 at most 1 second | target (NFR-19) | `revocation_propagation_seconds`. |
| Gateway residence time | p99 at most 1 ms | target (NFR-33), gated by Story 16.7 on EKS; the integration tests assert the rig budget of 3 ms (below) | `gateway_residence_seconds`. |

Three latency budgets are asserted by the integration tests of `make integration-tests` and `make tests-with-coverage` (story 3.2 of #23 and its review; before, the first two only printed the measurement and NFR-33 had no test). Each test prints its measurement next to the budget and fails when the p99 is above it. The measured values are of the 4-core compose host on 2026-12-01, without coverage instrumentation unless the row says otherwise:

| Budget | Value | Test | Measured p99 | Headroom |
| --- | --- | --- | --- | --- |
| Access-log channel send with a full channel (NFR-24) | p99 at most 1 ms over 10,000 sends | `access_log::a_full_channel_never_waits_and_its_send_p99_stays_within_the_budget_of_nfr_24` | 2.8 µs | about 350 x |
| Residence time of a rate-limited route with Valkey down (NFR-42) | p99 at most 12 ms over 200 requests: the NFR-33 budget of a rate-limited route (2 ms) plus `RATE_LIMIT_STORE_TIMEOUT` (10 ms in the test) | `gateway_rate_limit::residence_time_with_valkey_down_stays_within_the_budget_of_nfr_42` | 0.66 ms | about 18 x |
| Warm REST residence, rig budget of NFR-33 | p99 at most 3 ms over 1,000 warm requests through the in-process pipeline with the production forwarder, read from the `gateway_residence_seconds` events | `gateway_pipeline::proxy::warm_rest_residence_p99_stays_within_the_rig_budget_of_nfr_33` | 0.36 to 0.70 ms in the coverage build (10 runs) | about 4 x |

NFR-33 (warm REST residence p99 at most 1 ms) is asserted at a rig budget of 3 ms, not at its target. The target is set for a release build on a pod at no more than 60% CPU; this rig runs a debug or coverage build on a shared 4-core host, where the review of #23 measured the coverage build of `make tests-with-coverage` at p99 0.41 to 1.36 ms over 1,000 requests (one of 13 runs above 1 ms), and the review iteration 2 run measured 0.36 to 0.70 ms over 10 runs. The rig budget of 3 ms is about 2.2 times the worst of those measurements, so the test catches a regression of the residence path without asserting the pod target on a host that is not a pod. The 1 ms target itself stays gated by the benchmark of Story 16.7, and `make bench-spikes` prints its reference figures.

The gated part of NFR-14 (the gateway keeps deciding and proxying from a fresh snapshot with PostgreSQL, `iam-control`, User service and Valkey stopped, and shutdown and drain fail no in-flight request) is proven by the integration tests, not by this table; the production availability figures are not gated.

The alerts below are the thresholds of this guide; each threshold is a target that the first production weeks tune, not a measured value.

| Alert | Threshold | Severity | Runbook |
| --- | --- | --- | --- |
| `outbox_oldest_unpublished_seconds` | above 5 seconds / above 30 seconds | warn / page | [A state topic ahead of PostgreSQL](#a-state-topic-ahead-of-postgresql) |
| `anti_entropy_repairs_total` | any growth | warn | [Anti-entropy alerts](#anti-entropy-alerts) |
| `policy_fresh` | 0 for more than 30 seconds on any pod | page | [Rebootstrap of a fleet or of one pod](#rebootstrap-of-a-fleet-or-of-one-pod) |
| `policy_proof_age_seconds` | above half of `FRESHNESS_HARD_BOUND` / at it | warn / page | [Tuning `T_hard`](#tuning-t_hard) |
| `policy_digest_info`, `policy_derived_hash_info` | pods at one version disagree for 1 minute | page | [Rebootstrap of a fleet or of one pod](#rebootstrap-of-a-fleet-or-of-one-pod) |
| `policy_bootstrap_seconds` | above 30 seconds | warn | [Rebootstrap of a fleet or of one pod](#rebootstrap-of-a-fleet-or-of-one-pod) |
| `rate_limit_store_degraded` | grows for 5 minutes | warn | [Valkey degraded](#valkey-degraded) |
| `access_log_audit_pending` | above zero for `ACCESS_LOG_AUDIT_MAX_PENDING` | page | [Loki down](#loki-down) |
| `access_log_dropped_total` | any growth on the audit lane / sustained growth on the ordinary lane | page / warn | [Loki down](#loki-down) |
| `user_events_consumer_lag_seconds` | above 2 seconds / above 10 seconds | warn / page | [User service consumer lag](#user-service-consumer-lag) |
| `user_events_dead_letters_total` | any growth | page | [User service consumer lag](#user-service-consumer-lag) |
| `revocation_propagation_seconds` | p99 above 1 second | warn | [Emergency global cut-off](#emergency-global-cut-off) |
| `sync_fence_outcomes_total` | share of statuses other than complete above 1% for 15 minutes | warn | [Inspect policy propagation](#inspect-policy-propagation) |

## Verify a deployed release

`make ci` proves an image on a stack that is thrown away. The suite in `deploy/verify/` checks the release where it runs ([ADR 0039](adr/0039-verification-of-a-deployed-release.md)). The [cluster tests](k3d.md) run it against the chart, once green and once with a broken route policy.

`deploy/verify/run.sh <profile>` runs the lanes and writes `reports/summary.json`:

| Profile | Where | Lanes |
| --- | --- | --- |
| `verify` | test | guard, seed, functional smoke, event stream, contract test, smoke load of `health` |
| `nightly` | test, off peak | the same with 200 random examples per operation, then the average load of `health` |
| `smoke` | test and prod | read-only requests, and the certificate of the origin when `VERIFY_TLS_*` is set |

Exit status 0 means that every lane passed. A lane that could not run, because a setting or a tool is missing, is red.

| Setting | Meaning |
| --- | --- |
| `VERIFY_DOMAIN`, `VERIFY_HOST` | `vilnacrmtest.com` and `verify.vilnacrmtest.com`, or `localhost` and `verify.localhost` |
| `VERIFY_BASE_URL` | the gateway, without a path |
| `VERIFY_REPORT_DIR` | the directory of the report and the lane logs, `reports` by default and `/tmp/reports` in the image |
| `VERIFY_IAM_URL`, `VERIFY_DECISION_URL` | the management API and, where it is reachable, the decision API |
| `VERIFY_ADMIN_TOKEN_FILE`, `VERIFY_TOKEN_FILE`, `VERIFY_STRANGER_TOKEN_FILE` | tokens of an administrator, of `verify-reader` and of `verify-stranger`, which has no role |
| `VERIFY_PROBES_FILE` | for `smoke`: a JSON list of `method`, `path`, `status` and `marker` |

Two scripts keep the suite away from prod. `scripts/verify/guard.sh` runs before every write and refuses any host but the verify host of the test domain. `scripts/verify/readonly.sh` sends `GET` and `HEAD` only and refuses the paths of the management API.

The contract test covers read operations only. With the token of an administrator, a generated `POST /api/global-token-cutoffs` would end every session of the environment.

The profile `nightly` also holds an event stream open for 100 seconds and wants two heartbeats of the stub in it. Cloudflare ends an answer that is silent for 100 seconds.

The test environment must provide the stub upstream `verify-stub` (`scripts/ci/gateway-load-stub.py`, which the image contains), the verify host on the route of the edge and the three tokens.

### After every release

The shared workflow `deployed-verify.yml` of the organisation starts a suite after a release, waits for the result and opens an issue when it fails. It is a draft (926 of bootstrap-infrastructure), so nothing starts by itself yet. To turn it on, when it is on `main` there:

1. Copy `deploy/verify/deployed-verify.workflow.yml` into `.github/workflows/` as `deployed-verify.yml`. The file name matters: the promotion to prod asks for the runs of this file.
2. Replace `<COMMIT>` in both calls by one full commit of `main` of bootstrap-infrastructure.
3. Set the repository variable `DEPLOYED_VERIFY_ENABLED` to `true` when a runner can reach the host ([what is missing](platform-requests.md#still-missing-later)).

It runs `make test-deployed-smoke`, and in prod `make test-deployed-smoke-prod-safe`. Both only read: they send the requests of `deploy/verify/probes.json`, which two routes that do not exist answer with the headers of the gateway. No credential is needed.

The profile `verify` writes and needs the management API, which no runner outside the cluster reaches. Until the platform offers a way, an operator runs it in test after a release that changes routing, policy or the edge. This is not possible yet: the edge does not serve `verify.vilnacrmtest.com`, and the stub and the tokens are missing ([platform list](platform-requests.md#still-missing-later)).

1. Forward the ports: `kubectl -n api-gateway-test port-forward service/iam-control 18083:8081`, and the same for `service/iam-gateway-decision 19091:9091`. Give both their names in the test namespace on your machine, for the time of the run: the line `127.0.0.1 iam-control.api-gateway-test.svc iam-gateway-decision.api-gateway-test.svc` in `/etc/hosts`. The guard refuses a loopback address here, because it does not say which cluster is behind it. Never answer that with `VERIFY_DOMAIN=localhost`: that is for a local cluster, and with a forward to prod the profile would write there.
2. Put the three tokens into files that only you can read. A token may live for 15 minutes at most (`MAX_TOKEN_LIFETIME`), and the profile takes less.
3. Set the variables of the table above, with `VERIFY_BASE_URL=https://verify.vilnacrmtest.com` and `VERIFY_IAM_URL=http://iam-control.api-gateway-test.svc:18083` and `VERIFY_DECISION_URL=http://iam-gateway-decision.api-gateway-test.svc:19091`, and run `deploy/verify/run.sh verify`.
4. Record the exit status and `reports/summary.json` in the release. Red means: do not promote.

### The address of the client

Story 16.11. Before `api.vilnacrm.com` gets its public name, prove that the gateway sees the real client and that nobody can choose an address. Otherwise all clients share one limit, or a client escapes its own.

1. Forward the log store: `kubectl -n logs port-forward service/victoria-logs 9428:9428`.
2. Choose a path that refuses an anonymous request, and run from a machine outside the cluster:

   ```bash
   VERIFY_BASE_URL=https://api.vilnacrm.com VERIFY_LOGS_URL=http://127.0.0.1:9428 scripts/verify/client-address.sh /api/users
   ```

3. Exit status 0: the record of a plain request holds the network of your address (the gateway records no more), and forged `CF-Connecting-IP`, `X-Forwarded-For`, `X-Real-IP` and `Forwarded` headers changed nothing. Write down the date, the release and the output.
4. Check the certificate: `openssl s_client -connect api.vilnacrm.com:443 -servername api.vilnacrm.com </dev/null | openssl x509 -noout -issuer -subject -enddate`. The story asks for the certificate of the gateway, but Cloudflare ends the TLS of the client ([ADR 0040](adr/0040-plain-http-behind-the-platform-edge.md)), so it has to name this host and an issuer of Cloudflare.

Exit status 1 blocks the public name. Then set `clientAddress` to `{header: '', trustedCidrs: []}`, so that the gateway believes no header, and leave the host unpublished. The way back in is a repair of the edge, or the PROXY protocol between edge and gateway (`GATEWAY_PROXY_PROTOCOL`), which the gateway still speaks.

### A rolling restart under load

`tests/Load/verify/rolling-restart.js` sends a steady load to the verify route while someone replaces the pods. It restarts nothing itself.

1. Without a restart, run it once and note the rate of `failed_requests`. Pass that number to the next runs as `VERIFY_BASELINE_ERROR_RATIO`.
2. Run it again, and start the restart from Argo CD once the load is steady. The run keeps its connections, as the edge does.
3. Run it a third time with `VERIFY_FRESH_CONNECTIONS=true`, which opens a connection for every request.

A run is red when a request that reached the gateway got no answer, when more requests fail than the larger of 0.5 % and twice the baseline, or when k6 could not keep the rate. With two replicas all three have to be green. Test has one replica, so a short outage there is expected and is recorded, not repaired.

After the restart, compare the connections per pod on the metrics of the edge: a long difference means that the edge keeps its old connections. The gateway ends each one after about 10 minutes.

The [cluster tests](k3d.md) run it with two replicas on one node and `VERIFY_STRICT=true`, where every answer has to be 200: none failed in 280 seconds. Against a deployed gateway, an operator with access to the restart runs it. That has not been done yet.

### The loss of a pod under load

Story 16.17. `scripts/drill/pod-loss.sh` starts a load, deletes one pod of the gateway, the edge or the tunnel, and waits until as many pods as before are ready. It runs in test or a local cluster only, and refuses a cluster with the namespace of prod and a workload with fewer than two ready pods, whose loss is an outage and no drill.

1. Set the variables of `rolling-restart.js` as above, with `VERIFY_FRESH_CONNECTIONS=true` and `VERIFY_DURATION=60s`.
2. Run the drill for each part, and record the printed line in issue #59:

   ```bash
   DRILL_ENVIRONMENT=test scripts/drill/pod-loss.sh api-gateway-test app.kubernetes.io/name=iam-gateway -- k6 run tests/Load/verify/rolling-restart.js
   ```

   ```bash
   DRILL_ENVIRONMENT=test scripts/drill/pod-loss.sh edge app.kubernetes.io/name=traefik -- k6 run tests/Load/verify/rolling-restart.js
   ```

   ```bash
   DRILL_ENVIRONMENT=test scripts/drill/pod-loss.sh cloudflared app.kubernetes.io/name=cloudflared -- k6 run tests/Load/verify/rolling-restart.js
   ```

Exit status 0: the load kept its limits and the pods came back. `result` in the line names what failed. The [cluster tests](k3d.md) run it for the gateway and the edge with two pods each. They have no tunnel, and test has one pod of each part today, so the drill there waits for a second one.

## The state drill

`scripts/drill/kafka-restore-check.sh` checks that the policy state in Kafka equals the policy in PostgreSQL. Without an option it only reads the policy status, so it is safe everywhere, for example after a restore:

```bash
DRILL_IAM_URL=http://127.0.0.1:8081 DRILL_TOKEN_FILE=/run/secrets/token scripts/drill/kafka-restore-check.sh
```

With `--scheduled` it rehearses the repair, in `api-gateway-test` only. It starts one resync, waits for it, compares the version in Kafka with the committed one, checks every gateway pod and waits for a fresh audit anchor. It refuses prod: `DRILL_ENVIRONMENT` must be `test` or `local`, and the host must belong to that environment.

There are two drills:

| Drill | Where | When |
| --- | --- | --- |
| Loss of the topic: delete `iam.policy.state.v1`, create it again, rebuild it from PostgreSQL | a k3d cluster that is thrown away (`make k3d-drill`) | the first day of every quarter at 03:17 UTC, by `.github/workflows/kafka-state-drill.yml` |
| Rebuild with `--scheduled`, without a loss | the test cluster | by hand, after a change of the brokers and once a quarter |

The workflow adds each result to the issue `Kafka state drill: record`. A drill that fails, does not finish or lets a revoked token in also opens the issue `Nightly failed: Kafka state drill`. A revoked session has to stay revoked through the loss.

Every Monday `.github/workflows/kafka-state-drill-watch.yml` looks for the last passed run on `main`. After more than 100 days, or when there never was one since the workflow came, it opens the issue `Kafka state drill: overdue` and comments on it each week. Start the drill by hand on the Actions page, look why its schedule did not run, and close the issue when it passed.

For the drill in the test cluster, the principal needs the role `policy-drill`, and Kafka needs a user that may only read, as `iam-state-drill` of the cluster tests (`tests/k3d/kafka.yaml`). The chart declares none, because no pod of it is that user, so whoever starts the drill adds it first. The platform refuses a CronJob in the namespace of a service, so nothing starts it there:

1. Forward `iam-control` with its name in `/etc/hosts` [as above](#after-every-release), set `DRILL_IAM_URL=http://iam-control.api-gateway-test.svc:18083`, and put a token of the principal into a file that only you can read.
2. Run the script from a pod that reaches the brokers, or with a reader of your own in `DRILL_KAFKA_READER` (in a pod the URL has no port 18083), and set `DRILL_ENVIRONMENT=test`.
3. Add the report to the issue `Kafka state drill: record`.

The report is one JSON line on standard output:

| `result` | Meaning | Next step |
| --- | --- | --- |
| `passed` | Kafka, PostgreSQL and every pod agree | none |
| `resync_refused`, `resync_without_location` | the resync was not accepted | the status is on standard error; 403 means that the principal lacks the role `policy-drill` |
| `resync_failed`, `resync_not_completed` | the bulk operation failed or took too long | read it at `GET /api/bulk-operations/{id}` |
| `version_gap` | Kafka is behind PostgreSQL | [Anti-entropy alerts](#anti-entropy-alerts) |
| `no_pods`, `pods_behind` | no gateway pod, or one that does not follow | [Rebootstrap of a fleet or of one pod](#rebootstrap-of-a-fleet-or-of-one-pod) |
| `anchor_stale` | no audit anchor arrived in time | check the maintenance task of `iam-control` |
| `status_unavailable` | the policy status could not be read | the readiness of `iam-control` |

`windowSeconds` is the length of the drill. Copy it and the versions to the availability record of the organisation. A fresh anchor says that anchors are being published, not that one was verified: compare them through `GET /api/security-audit-events/chain-verification`.

The drill never deletes a topic of a deployed cluster. Comparing anchors that are kept outside the database stays a human task.

## Measure the capacity of a cluster

The sizes in the chart are provisional. [ADR 0035](adr/0035-one-zone-sizing-behind-the-shared-edge.md#measurement-plan) holds the plan: what to measure and which value each figure sets. Nothing has been measured in a cluster yet.

The measurement needs the live clusters, so it is this runbook and not a test. Do it once in test, and again in prod before the host gets its public name.

1. Run off peak. Test and prod may share nodes, and a load test takes CPU from both. Stop when an alert of another service fires.
2. Measure memory first. In the compose stack a gateway pod with 1,000,000 users held 1.18 GiB, and the budget of the whole service is 0.50 GB. Load the policy size that VilnaCRM expects, then read the memory of the pods (`kubectl top pod`, or `container_memory_working_set_bytes` when the platform collects it) for an hour, through one bulk change and one restart.
3. Seed the verify route (`scripts/verify/seed.sh`), then run the `average` profile against it in steps of 25 requests per second, five minutes each, until a gateway pod uses 70 % of a core or the p95 of `gateway_residence_seconds` leaves the budget.
4. Read the results from the metrics store and not from k6, which also measures the way to the cluster:

   ```promql
   histogram_quantile(0.95, sum by (le) (rate(gateway_residence_seconds_bucket{namespace="api-gateway-test"}[5m])))
   ```

5. Run the same scenario to the ClusterIP and through the tunnel. The difference is the cost of the edge.
6. Leave one event stream idle for five minutes through the tunnel. It has to live, because the service behind it sends a heartbeat.
7. Write down the node type, the date, the image digest, the command and the result, in [Results of the benchmark and fault runs](#results-of-the-benchmark-and-fault-runs).
8. Change the chart in one pull request together with the record, and set the ADR to accepted:

   | Figure | Value of the chart |
   | --- | --- |
   | CPU at the expected rate, plus 30 % | `vilna-service.resources.requests.cpu` |
   | Highest memory, plus 20 % | `vilna-service.resources.requests.memory` and `limits.memory`, which stay equal |
   | p95 at the expected rate, rounded up to the next bucket of the histogram | `alerts.p95BudgetSeconds` |
   | Sum of all pods in a rollout | `capacity`, together with the quota of the namespace |

## Database roles

Story 16.9 (NFR-23, NFR-30). The security audit chain ([ADR 0019](adr/0019-security-audit-log-and-access-decision-log.md)) detects corruption and tampering by anyone who cannot also disable its trigger and rewrite the external anchors. That holds in production only when the process that serves traffic cannot disable the trigger, so production uses two PostgreSQL roles, and the service never holds the owner role.

| Role | Used by | Secret of the chart | Rights |
| --- | --- | --- | --- |
| Owner (for example `iam_owner`) | the `iam-migrate` Job (`service migrate`) only | `iam-migrate-database` | owns every `iam_*` table and the audit trigger; the only role that can run DDL, `ALTER TABLE`, `DISABLE TRIGGER` or `TRUNCATE` |
| Runtime (for example `iam_runtime`) | `iam-control` (`service serve`) and the `iam-bootstrap` Job | `iam-control-database` | `SELECT`, `INSERT`, `UPDATE` and `DELETE` on the tables whose rows change; on the audit table `iam_security_audit_events` only `SELECT` and `INSERT`; `SELECT` and `UPDATE` on the one-row `iam_security_audit_chain_head`; no `ALTER`, `TRUNCATE`, `REFERENCES` or `TRIGGER` right and no ownership |

The gateway pods hold no database Secret and no database network path ([ADR 0015](adr/0015-iam-is-the-api-gateway-split-planes-one-image-two-run-modes.md)).

The platform creates both roles, the database and the schema of the clusters, and no right on a table. For any other database, [`roles.sh`](../deploy/database/roles.sh) does it once. The rights come from `iam-migrate` itself: with `DATABASE_RUNTIME_ROLE`, which the chart sets, `service migrate` ends with one transaction that takes every right on the tables and sequences of the owner from the runtime role and gives those of the table above. So they are right before `iam-bootstrap` starts, and a right that somebody added by hand is gone after the next release. The list is in [`runtime_rights.sql`](../crates/service/src/command/migrate/runtime_rights.sql). A new table gets all four rights; a migration that adds a table which only grows needs a line there.

1. Without the platform only: as the database administrator run `deploy/database/roles.sh` with a password for each role from the secret store.
2. Let `iam-migrate` run with the owner's credential in `iam-migrate-database`. When the runtime role does not exist, or is the owner, the Job fails and the release stops.
3. Put the password of the runtime role under the key `password` into the Secret `iam-control-database` of the namespace `api-gateway-secrets` and restart `iam-control`. The user name and the address are values of the chart.
4. Check the separation: as the runtime role, `UPDATE iam_security_audit_events SET outcome = outcome` and `ALTER TABLE iam_security_audit_events DISABLE TRIGGER ALL` must both fail with `permission denied` (or with the message of the trigger for the update), and an audited change through the API must still succeed. Record the result in the ticket.
5. Keep the chain anchors outside the database owner's control: an external pipeline stores the `seq` and `hash` of every `iam.security_audit.anchored` event of `iam.events.v1` and passes them to the chain verification (`GET /api/security-audit-events/chain-verification`).

A grant that the service needs and the runtime role lacks shows as an `iam-control` log line with `permission denied for table <name>` and a 500 on the operation that touched it; add it to `runtime_rights.sql`, never the owner role. The [cluster tests](k3d.md) install the chart this way, repeat the check of step 4 and write through the API with the runtime role. No deployed database has been checked yet.

## The archive of access decisions

Story 16.15. The log store keeps decisions for three days in prod and two in test. What is older is in the locked archive of the platform, which keeps a line for at least 400 days ([ADR 0038](adr/0038-victorialogs-as-the-access-log-store.md)). `GET /api/access-decisions` does not read it: a range that starts earlier is refused with 422, and the message names the oldest time that can be searched. A read by id of an older decision answers 404.

The gateway writes one line of JSON for each record of both lanes to standard output. The collector of the platform finds it by `audit_event`, keeps the fields below and writes it to `logs/gateway/<year>/<month>/<day>/` in the bucket, within 15 minutes.

| Field | Holds |
| --- | --- |
| `audit_event` | the lane and the kind: `audit.decision`, `access.decision`, `audit.aggregate`, `access.aggregate` |
| `outcome`, `reason` | `allow`, `deny` or `error`, and the reason code |
| `operation` | the HTTP method, never a path |
| `user_id` | the user; a service has none |
| `trace_id` | the request id without dashes, when it is a UUID |
| `source_address` | the address of the client; the archive keeps only its network |
| `decision_id`, `route_id`, `status`, `count` | written by the gateway and dropped by the collector until [the platform](platform-requests.md#still-missing-later) keeps them |

The ordinary lane is sampled (`LOG_ALLOW_SAMPLE_RATE`), so the archive holds every audit record and only a part of the plain allows. A burst above the budget of a class is one `aggregate` line for each second, route, status and reason. A record that the gateway drops, which `access_log_dropped_total` counts, is in neither place. The security audit log in PostgreSQL, which holds every change of a policy, does not depend on this archive.

Find a decision that is no longer in the store:

1. Note the day in UTC, and the user or the request id (`x-request-id` of the answer).
2. Give rclone a remote `archive` with a token that can only read the bucket. For a copy on disk set `ARCHIVE_SOURCE` to its directory above the years instead.
3. Search the day. The first hours after it are searched too:

   ```bash
   scripts/verify/archive-find.sh --day 2026-12-01 --trace-id 0190f2a8-7b3c-4d4e-8f10-1234567890ab
   ```

   ```bash
   scripts/verify/archive-find.sh --day 2026-12-01 --user-id "$USER_ID" --outcome deny
   ```

Every match is one line of JSON. Exit status 1 means that no line matches, and 2 that the day could not be read or that the archive holds nothing of it. The script deletes its copy, which holds the ids of people. Without it, `rclone copy`, `zcat` and `jq` do the same by hand.

Check the archive once after it is turned on, and after every change of the collector. Take a day that is over and still in the store, and compare the two numbers:

```bash
scripts/verify/archive-find.sh --day 2026-12-25 --count
```

```bash
curl http://127.0.0.1:9428/select/logsql/query --data-urlencode 'query=_time:2026-12-25Z kind:gateway | stats count()'
```

The bucket may hold a few lines more, because an interrupted upload is repeated. Fewer lines are a loss: look at the alerts of the collector. The script is tested against files in the form of the platform. No archive is live yet, so the search in the real bucket is still to be rehearsed.

## Rebuildability of a gateway pod

Story 16.9 (NFR-28). A gateway pod keeps no state of its own: it rebuilds its complete policy from the state topic `POLICY_TOPIC` and never reads PostgreSQL. A pod that is bootstrapped from the state topic reaches the PostgreSQL digest and decides the corpus as `iam-control` does, which NFR-28 relies on: the bootstrap refuses to publish a snapshot whose computed digest differs from the digest of the highest complete `__head` record, and that digest is the one PostgreSQL computes for the same policy version, so a pod that serves is at the PostgreSQL state of its published version. The decision rule is one function over the same inputs in both planes (`DecisionPolicy`), so the same policy gives the same decision.

That is why every recovery of the gateway in this guide is a restart: a lost pod, a lost node or a wiped fleet is replaced by pods that bootstrap from the topic ([Rebootstrap of a fleet or of one pod](#rebootstrap-of-a-fleet-or-of-one-pod)), and a damaged topic is repaired from PostgreSQL by the [resync](#resync-the-policy-state). The anti-entropy task keeps proving the equality: it bootstraps a shadow copy from the topic every `ANTI_ENTROPY_FULL_INTERVAL`, compares its digest with PostgreSQL, and raises the `resync` alert on a mismatch ([Anti-entropy alerts](#anti-entropy-alerts)); the pods of a healthy fleet report one `policy_digest_info` at one `policy_applied_version` ([Metrics](#metrics)).

Evidence: the bootstrap of a pod against the compose broker is tested in `crates/service/tests/integration/gateway_bootstrap.rs`, the mismatch of a topic digest with PostgreSQL in `crates/authorization/iam/application/src/anti_entropy/tests.rs`, the equality of the two decision paths over the maintained decision corpus (`crates/authorization/iam/domain/src/policy/decision_policy/tests/corpus_cases.rs`) in `crates/service/tests/integration/decision_corpus.rs` (PostgreSQL against the snapshot replayed from its state rows) and the equality of a bootstrapped pod with PostgreSQL (version, digest and corpus decisions, from a topic that the relay publishes from a real database) in `crates/service/tests/integration/gateway_bootstrap_equivalence.rs`. The pure rule over the same cases is `crates/authorization/iam/domain/src/policy/decision_policy/tests/corpus.rs`. The equality at the scale of an EKS fleet (50, 200 and 400 MB of state, one and several joiners) is test T8 of Story 16.7 and is not measured yet.

## Results of the benchmark and fault runs

Story 16.9 (NFR-30). The measured results of Story 16.7 (latency, capacity, propagation, bootstrap, memory, Valkey and Loki on EKS reference nodes) and of Story 16.8 (broker failover, zombie leader, zone partitions, Sync-Fence and stream scale) replace the estimates of this guide. Both stories need an EKS cluster with the AWS Load Balancer Controller, cert-manager, Strimzi, Valkey, Loki and Grafana Alloy, which is an external prerequisite that does not exist yet, so neither has run and this guide holds no measured result of either. Every figure in [Availability, recovery and alert targets](#availability-recovery-and-alert-targets), in the runbooks above and in [ADR 0031](adr/0031-first-release-sizing-and-deferred-large-fleet-mechanisms.md) is a target or an estimate, and stays labelled that way until the run that replaces it has happened.

| Estimate or target | Replaced by | Status |
| --- | --- | --- |
| Gateway residence time, end-to-end added latency, capacity per worker vCPU, knee | T1 to T4, T11, T12 (Story 16.7) | pending the EKS run of Story 16.7 |
| Commit-to-applied propagation, Sync-Fence latency, request latency during bulk changes | T6, T6b, T7 (Story 16.7), T19 (Story 16.8) | pending the EKS runs of Stories 16.7 and 16.8 |
| Single-joiner bootstrap time and snapshot memory | T8, T13 (Story 16.7) | pending the EKS run of Story 16.7 |
| Scale-out, rolling update and pod kill at 1,000 rps | T9, T10, T25 (Story 16.7) | pending the EKS run of Story 16.7 |
| Zone-local routing share, Valkey degradation, Loki query durations | T24, T30, T31 (Story 16.7) | pending the EKS run of Story 16.7 |
| `T_hard` of 15 seconds and the proof gap at a leader crash | T14, T15 (Story 16.8) | pending the EKS run of Story 16.8 |
| Pod and zone behaviour under a Kafka loss | T16, T16b, T17 (Story 16.8) | pending the EKS run of Story 16.8 |
| Digest and derived-state corruption, zombie relay batch | T20 (Story 16.8) | pending the EKS run of Story 16.8 |
| User service revocation end to end | T32 (Story 16.8) | pending the EKS run of Story 16.8 |
| Subscription scale and stream re-authorization | T22, T33 (Story 16.8) | pending the EKS run of Story 16.8 |
| RPO of 1 minute and recovery time objective of 15 minutes of PostgreSQL | a failover drill in production | not run |

When a run completes, its result is entered in the table of the [first measurements](#first-measurements) style (value, node type, date, commit), the row above is removed, the estimate it replaced is relabelled as measured with the node type and the date, and ADR 0031 is updated in the same pull request.

## Performance baselines (issue #23)

Story 3.1 of #23 measured the baselines after the optimizations of epics 1 and 2. No threshold was changed by this run. Story 3.2 applied the budgets derived from it: three times the highest measured p99, rounded up to 10 ms, at least 50 ms and never above the earlier value. `gateway-proxy` p(99) budgets are 50 ms for every profile (were 500, 200, 1000 and 5000 ms; measured 4.24, 4.55, 7.57 and 5.92 ms). `iam-management` budgets are 170, 200, 1000 and 1350 ms (were 2000, 200, 1000 and 5000 ms) and its write target is 1890 ms (was 2000 ms). The revocation test `latency.rs` asserts a p99 below 750 ms (`NFR_19_TEST_BUDGET`; the 1 s requirement of NFR-19 and its alert are unchanged): its highest p99 was 156 ms here and 332 ms in the coverage build. The `health` budgets are protected configuration and stay unchanged.

- Date: 2026-12-01. Commit: `baa0ac7` (production image `api-gateway-service-app:prod` built from it, release profile with fat LTO and one codegen unit).
- Machine: 4-core local compose host (Linux), the development project running beside the measurement project; one load or measurement run at a time.
- Stack: the compose project `api-gateway-service-load` from `docker-compose.yml` and `docker-compose.load_test.override.yml` with the profile `gateway`: `app` (`service serve`) on port 18082, the gateway `iam-gateway` (namespace `iam`, host `iam.qa.test`) on port 18083 and a second gateway in namespace `local` on port 18084 in front of the stub upstream `gateway-stub`; `STREAM_IDLE_TIMEOUT=2s`, `UPSTREAM_ENDPOINTS_HOST_FILE=./config/upstream/gateway-load-endpoints.json`, static Sync-Fence discovery; administrator bootstrapped with `iam-bootstrap --admin-service`, routes of host `localhost` seeded with `scripts/ci/gateway-load-seed.sh`; test tokens signed with a local test key.
- Load generator: k6 from `make/tool-versions.mk` on the same host (`--network host`), so the generator and the stack share the four cores.
- Run count: one run per profile and scenario unless the table says otherwise. The p50, p95 and p99 are those of k6's end-of-run summary; for the gateway scenarios they are taken over the requests tagged `kind:budgeted` (the budgeted metric), for `health` over all requests. "rps" is k6's `http_reqs` rate over the whole run. 5xx: none was seen; for each run every check passed or the failing checks are explained in the row, and the logs of `app` and both gateways hold no response status of 500 or above.

### `health` (`GET /api/health`)

Run with `make smoke-load-tests`, `make average-load-tests`, `make stress-load-tests` and `make spike-load-tests` (`BUILD_IMAGE=0`, `LOAD_TEST_APP_PORT=18082`), each in its own freshly started `-load` project (the gateway scenarios were skipped there: the target's environment has no gateway).

| Profile | p50 (ms) | p95 (ms) | p99 (ms) | Budget (ms) | Requests | rps | 5xx | Dropped iterations | Checks |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `smoke` | 4.25 | 7.53 | 9.81 | 50 | 101 | 10.1 | 0 | 0 | 101 of 101 |
| `average` | 3.77 | 6.51 | 8.5 | 200 | 324 | 20.2 | 0 | 0 | 324 of 324 |
| `stress` | 5.27 | 237.75 | 349.39 | 1000 | 1949 | 121.8 | 0 | 0 | 1949 of 1949 |
| `spike` | 6.36 | 206.47 | 232.79 | 5000 | 999 | 99.9 | 0 | 0 | 999 of 999 |

The same scenario run by `tests/Load/run-<profile>-load-tests.sh` against `app` of the QA stack measured p99 12.49 ms (smoke), 9.28 ms (average), 72.51 ms (stress) and 15.4 ms (spike), every check passed.

### `gateway-proxy` (data plane, port 18084)

Run by the runner of the make targets, `tests/Load/run-<profile>-load-tests.sh` (or `tests/Load/execute-load-test.sh gateway-proxy …` for a single scenario), with `API_HOST`/`API_PORT`, `GATEWAY_URL=http://localhost:18084`, `GATEWAY_ACCESS_TOKEN`, `GATEWAY_REVOKED_TOKEN` and `GATEWAY_EXPECT_1001=true` against the running QA stack. The make targets themselves cannot run this scenario on that stack: `scripts/with-load-test-stack.sh` starts its own `-load` project without a gateway, drops its database and removes the project with its volumes on exit.

| Profile | Configuration | p50 (ms) | p95 (ms) | p99 (ms) | Budget (ms) | Requests | rps | 5xx | Dropped iterations | Checks |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `smoke` | as shipped (20 rps) | 0.88 | 2.45 | 4.24 | 500 | 223 | 14.3 | 0 | 0 | 286 of 286; passed |
| `average` | as shipped (1,000 rps, 1,000 virtual users) | 0.21 | 1.12 | 3.2 | 200 | 132003 | 1100.0 | 0 | 0 | 2.82%; failed: about 97% of the requests ended with `EOF` (connection limits, below) |
| `stress` | as shipped (2,000 rps, 2,000 virtual users) | 0.27 | 2.33 | 6.22 | 1000 | 264003 | 2199.9 | 0 | 0 | 1.62%; failed, same cause |
| `spike` | as shipped (2,000 rps, 2,000 virtual users) | 0.27 | 1.77 | 4.82 | 5000 | 66001 | 2199.8 | 0 | 0 | 1.47%; failed, same cause |
| `average` | variant: same rate, at most 14 virtual users per workload, GraphQL parse limits raised | 0.47 | 1.95 | 4.55 | 200 | 108690 | 868.4 | 0 | 11665 (streams) | 99.99%; 5 SSE checks failed |
| `stress` | variant, as above | 0.62 | 3.89 | 7.57 | 1000 | 215316 | 1724.7 | 0 | 25044 (streams) | 99.99%; 15 SSE checks failed |
| `spike` | variant, as above | 0.61 | 2.93 | 5.92 | 5000 | 54007 | 1606.3 | 0 | 6090 (streams) | 99.98%; 9 SSE checks failed |

The shipped `average`, `stress` and `spike` profiles cannot pass from one load generator against one gateway. k6 opens one connection per virtual user, and the gateway admits 64 connections per client address and 32 per subject (`EdgeLimits::default()`, `crates/service/src/bootstrap/gateway/edge.rs`; not configurable), so it closes the others before any response, which k6 reports as `EOF`. The p99 of those runs is therefore mostly the time of a refused connection and is not a latency baseline. The unique documents of the cache-miss share also exceed `GRAPHQL_PARSE_MISSES_PER_SECOND` (default 20 per subject), so with one token they are answered 429 by design. The variant keeps the offered rates of the shipped profiles and caps the virtual users with a local, git-ignored `tests/Load/config.json` (`vus` 12, `maxVus` 14), and raises `GRAPHQL_PARSE_MISSES_PER_SECOND` and `GRAPHQL_PARSE_BYTES_PER_SECOND` on the gateway: every proxied check then passes at about 900 and 1,800 proxied requests per second. Its dropped iterations are the stream share (100 or 200 iterations per second that each hold a connection for 2 to 12 seconds), which 16 virtual users cannot carry. `http_req_failed` (about 15%) counts the expected 401 of the revocation probe and the 429 of the rate-limited route. These are the proxied latencies to derive the budgets from; a run of the shipped profiles needs several client addresses and subjects, which is the setting of the benchmark runs of Story 16.7. The shipped `average`, `stress` and `spike` profiles are therefore sized for the multi-generator benchmark of Story 16.7, and `make average-load-tests` cannot run them here: it starts no gateway (`scripts/with-load-test-stack.sh`). NFR-2 (zero `5xx` on a proxied route under the average scenario) holds: the shipped `average` row above ran 132,003 requests at 1,100 requests per second with no response of 500 or above. Reproduce it with `tests/Load/execute-load-test.sh gateway-proxy false true false false average-` and the gateway variables above ([Load testing](load-testing.md#what-the-shipped-profiles-of-gateway-proxy-are-for)); its non-zero exit comes from the `EOF` checks, not from a `5xx`.

### `iam-management` (control plane, port 18082)

Run with `IAM_ADMIN_TOKEN` (the bootstrapped administrator) and `IAM_NO_RIGHTS_TOKEN`. Each of `average`, `stress` and `spike` ran on a freshly reset and seeded stack: a second run against the same database replays the role creates of the first (the names and idempotency keys `load-role-<VU>-<ITER>` repeat), and its permission writes then fail with 412 (1,701 such checks in the first attempt, exactly the 412 responses in the log of `app`).

| Profile | p50 (ms) | p95 (ms) | p99 (ms) | Budget (ms) | Write target (ms) | Requests | rps | 5xx | Dropped iterations | Checks |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `smoke` | 38.25 | 50.42 | 56.33 | 2000 | 2000 | 224 | 22.2 | 0 | 0 | 224 of 224 |
| `average` | 40.03 | 78.06 | 107.51 | 200 | 2000 | 10560 | 88.0 | 0 | 0 | 10560 of 10560 |
| `stress` | 49.72 | 384.44 | 628.3 | 1000 | 2000 | 21121 | 175.9 | 0 | 0 | 21121 of 21121 |
| `spike` | 85.97 | 357.73 | 449.46 | 5000 | 2000 | 5285 | 173.3 | 0 | 0 | 5285 of 5285 |

The budgeted requests are the administrative writes (create, both permission replacements and any repeat of a 409), so p50, p95 and p99 above are write latencies; the requests and rps include the refused flood.

### Revocation (NFR-19)

On the QA stack, five runs of `POST /api/session-revocations` for one session each: 50 events one at a time (a new user each), and a burst of 100 concurrent revocations of 100 sessions of one user. The time is measured from the acknowledgement (the `201` of the write) to the first `401` of the revoked token on each gateway (port 18083, host `iam.qa.test`, and port 18084, host `localhost`); "every gateway" is the later of the two. The `201` of a revocation-class write already waits for its propagation (see [Write modes of revocation-class writes](#write-modes-of-revocation-class-writes)), so the time from sending the request to the 401 is given as well. No event was missed (750 of 750 enforced on both gateways).

| Shape | Runs | Acknowledgement to 401, every gateway: p50 (ms) | p99 per run (ms) | Highest p99 (ms) | Send to 401: highest p99 (ms) |
| --- | --- | --- | --- | --- | --- |
| one at a time, 50 events | 5 | 1.21 to 1.58 | 3.79, 2.91, 2.98, 5.46, 9.59 | 9.59 | 76.0 |
| burst of 100 about one user | 5 | 22.45 to 68.69 | 47.71, 90.23, 124.29, 88.69, 38.4 | 124.29 | 713.2 |

The burst times include the scheduling of the 100 polling threads of the measuring client on the same four cores.

`crates/service/tests/integration/user_events/latency.rs` (`the_p99_from_acknowledgement_to_enforcement_stays_below_one_second`), run five times in the development `app` container: from the broker acknowledgement of each event to the first 401 on both in-process pods.

| Shape | p50 per run (ms) | p99 per run (ms) | Highest p99 (ms) |
| --- | --- | --- | --- |
| one event at a time, 100 events | 42.9, 44.3, 42.5, 43.8, 42.3 | 80.59, 78.77, 83.33, 81.70, 79.24 | 83.33 |
| burst of 100 events | 60.8, 59.7, 57.1, 58.2, 80.9 | 80.24, 77.93, 70.96, 73.39, 156.25 | 156.25 |

All five runs passed. The revocation baseline is the highest p99 of the five runs: 156.25 ms (burst of 100, compose test) and 124.29 ms (burst of 100, QA stack, acknowledgement to 401 on every gateway).

### The first event after an idle period

The acceptance check of story 1.5 of #23: the QA stack received no request for 5, 10 and 15 minutes (back to back, the last request of each period being the readiness check of the session that is then revoked), then one session was revoked through `POST /api/session-revocations`.

| Idle period | Acknowledgement (ms) | Acknowledgement to 401, port 18083 (ms) | Acknowledgement to 401, port 18084 (ms) | Send to 401 on every gateway (ms) |
| --- | --- | --- | --- | --- |
| 5 minutes (revoked at 03:45:22 UTC) | 47.19 | 2.39 | 1.45 | 49.58 |
| 10 minutes (revoked at 03:55:23 UTC) | 43.43 | 1.89 | 1.05 | 45.32 |
| 15 minutes (revoked at 04:10:23 UTC) | 53.09 | 1.29 | 2.35 | 55.44 |

The first event after an idle period is no longer slow: all three stay below 60 ms from the request to the 401, against 1.9 to 2.7 seconds before #23. Over the idle windows the logs of `app` and both gateways hold no warning or error other than the periodic `KAFKA_CONFIG_GATES is relaxed` notice, and none of `user events could not be polled`, `a user event could not be applied; it is tried again`, a producer back-off or `state topic is ahead`. The stack runs one control-plane replica, so the takeover of candidate (a) cannot occur, and it does not consume the User service topic (`USER_EVENTS_TOPIC` is not set for `app`), so the consumer's failure path, candidate (b), is not covered by this check; the compose test above covers the consumer without an idle period.

### Memory and the allocator (Story 2.2 of #23)

The first A/B run of the branch against `main` found about twice the memory on the branch (peak of `docker stats`: `iam-control` 65 to 119 MiB against 23 to 45, the gateway 59 to 91 MiB against 29 to 44). The cause is the global allocator, mimalloc, with its default options: every other branch change (copy-on-write metrics and `SharedMap`, the non-blocking log writer with its default queue, the Kafka client settings, the PostgreSQL pool, fat LTO) was left in place by the variant that only removed mimalloc, and that variant is back at the level of `main`. mimalloc commits its arenas up front (`MIMALLOC_ARENA_EAGER_COMMIT`) and keeps freed pages for a short delay before it returns them to the kernel (`MIMALLOC_PURGE_DELAY`, 10 ms), and each of the tokio workers holds heaps of its own. The `prod` stage of the `Dockerfile` therefore sets `MIMALLOC_ARENA_EAGER_COMMIT=0` and `MIMALLOC_PURGE_DELAY=0`, which the process reads when it starts (they are image defaults: a deployment may override them, and a binary run outside the image has to set them itself). The unit test `the_production_image_commits_mimalloc_arenas_on_first_touch_and_purges_freed_pages_at_once` of `crates/service/src/main/tests.rs` asserts the pair.

Measured on 2026-12-02 in the isolated `api-gateway-service-load` project, one image per variant built from a clean `git archive` of commit `4c9171a` (fat LTO, one codegen unit): idle after start plus 10 s, then 15 s of warm-up and the fixed 800 offered rps `gateway-proxy` run of 60 s, then the `iam-management` average run (40 rps, 120 s), then 120 s without load. The figures are the resident anonymous memory of the cgroup in MiB (`memory.stat`, so without the page cache of the binary) and the peak of `docker stats`; the host was shared with other builds and tests (load average 10 to 30), so the CPU column is indicative only (CPU seconds of the gateway per 1,000 requests of the 800 rps run, idle rate subtracted).

| Variant | Gateway idle | Gateway peak under 800 rps | Gateway CPU s/1k | `iam-control` idle | `iam-control` peak after the `iam-management` run | `iam-control` 120 s after the load |
| --- | --- | --- | --- | --- | --- | --- |
| `main` (system allocator, no LTO) | 26.8 | 43.4 | 0.502 | 17.0 | 70.4 | 42.6 |
| branch, mimalloc defaults | 55.6 | 93.5 | 0.535 | 40.2 | 177.1 | 56.3 |
| branch, system allocator | 30.3 | 47.3 | 0.591 | 15.8 | 53.4 | 44.2 |
| mimalloc, `PURGE_DELAY=0` | 49.5 | 79.3 | 0.531 | 26.7 | 92.9 | 37.8 |
| mimalloc, `ARENA_EAGER_COMMIT=0` | 32.0 | 52.5 | 0.530 | 19.3 | 55.7 | 38.1 |
| mimalloc, both (the image default now) | 31.1 | 44.6 | 0.409 | 12.3 | 38.0 | 28.9 |

A 10-minute run at 800 rps, with a sample every 30 s, shows no growth that is not by design: the gateway grows from about 27 to 30 MiB to about 100 MiB on `main` and with both options, because the `gateway-proxy` scenario sends a document that no earlier request sent for 3 of every 20 iterations and the cache of analysed GraphQL documents fills up to its 64 MiB bound (`DOCUMENT_CACHE_BYTES`, the same on `main`); with the mimalloc defaults the same run ended at 129 MiB (peak 152 MiB). `iam-control` and the second gateway stayed flat in all three runs.

## Logs and request ids

Every command writes one JSON object per line: `serve` and `gateway` on stdout, every other command on stderr, because its stdout holds a result (a document, a report or `configuration OK`). A panic, a usage error and an invalid configuration are lines of the same form. Keys:

| Key | Present | Content |
| --- | --- | --- |
| `timestamp` | always | RFC 3339, UTC, microseconds |
| `level` | always | `ERROR`, `WARN` or `INFO`; `DEBUG` and `TRACE` in `APP_ENV=dev` only |
| `service` | always | the name of the service |
| `release` | always | `SERVICE_VERSION`, else `SERVICE_REVISION`, else `unknown` |
| `environment` | always | `DEPLOYMENT_ENVIRONMENT`, else `APP_ENV` |
| `target` | always | Rust module path, or `audit` for audit entries |
| `message` | always | fixed text from the list below |
| `request_id` | inside a request | the id of the request |
| `trace_id` | inside a request | the trace of the caller, when it sent a valid W3C `traceparent` header; the gateway passes the header on, so the lines of the upstream have the same id |
| `operation`, `dependency`, `error.kind` | on every failure | what was done, with what, and why it failed, in fixed words |
| `error`, `error.code`, `duration_ms`, `attempt` | on a failure, when known | the scrubbed error chain, the code of the dependency (an SQLSTATE, a Kafka error number), how long the call took, the number of the attempt |
| other fields | per message | flattened into the top level |
| `span` | inside a request | the innermost open span: `{"name":"http.request","http.request.method":…,"http.route":…,"request_id":…}`; on the public listener `gateway.request` with the route id and the decision; or a span opened inside the request. A method outside the HTTP standard is written as `_OTHER`, because a client may send any word |
| `spans` | inside a request | every open span, outermost first |

Fixed messages:

| Message | Level | Fields | Meaning |
| --- | --- | --- | --- |
| `invalid configuration` | ERROR | failure, `variable`, `reason` | one entry per problem; the command then exits with status 2 |
| `the command line is not valid` | ERROR | failure, `reason`, `argument` | a usage error; the command exits with status 2 |
| `command failed` | ERROR | failure | a command that is no server failed and exits with status 1 |
| `listening` | INFO | `addr`, `env`, `version` | start-up marker of `serve` |
| `request completed` | INFO | `http.response.status_code`, `duration_ms` | the access log, exactly one per request, `/ping`, 404 and 405 included |
| `request failed` | ERROR | failure | the error chain behind a 5xx problem |
| `panic` | ERROR | failure, `panic`, `panic.location` | the place, and the text when it is fixed in the source; the request gets a 500 problem and the process keeps running |
| `health probe failed` | WARN | failure | see the health-probe runbook |
| `event publication failed` | ERROR | failure, `event_name`, `event_id` | one per failing subscriber; the request still succeeds |
| `domain event` | INFO, target `audit` | `event_name`, `event_id`, `aggregate_id`, `occurred_at` | the audit subscriber |
| `shutdown signal received` | INFO | `signal` | start of the shutdown sequence |
| `grace period elapsed, forcing shutdown` | WARN | `grace_period_ms` | `serve` then exits with status 1 |
| `stopped` | INFO | none | `serve` then exits with status 0 |
| `serve failed` | ERROR | failure | bind or runtime failure; `serve` then exits with status 1 |
| `waiting for database` | WARN | failure | one failed attempt of a command to connect |

"Failure" stands for the fields `operation`, `dependency`, `error.kind` and, when known, `error`, `error.code`, `duration_ms` and `attempt`. Lines written outside a request (start-up, shutdown) carry no request id. Each batch of a singleton task (such as the maintenance task) runs inside a `singleton.batch` span whose field `task` names the task.

The level filter is `LOG_LEVEL`. It takes `tracing_subscriber::EnvFilter` directives: a level such as `warn`, or per-target levels such as `info,sqlx=warn,audit=info`. An invalid directive is a configuration error, and so is a directive that switches on `debug` or `trace` outside `APP_ENV=dev`: the libraries print whole requests at these levels.

### What the log never holds

No line holds personal data or a credential: no name, e-mail address, phone number, client address, user agent, header, cookie, query string, body, password, token, session id or hash of one of them. A client address is written as its network only (`203.0.113.0/24`, `2001:db8:1::/48`); the archive line has the first address of that network. An upstream may name persons in a path, so the log names a route by its template or id. Four layers keep this true ([ADR 0043](adr/0043-safe-logging.md)):

1. The type `Sensitive<T>` holds every credential of the configuration. Its Debug output is `[REDACTED]`, and it cannot be formatted or serialised.
2. `cargo xtask log-policy`, part of `make architecture`, refuses a log statement with Debug output, a raw error, a message that is no literal, constant or `&'static str`, a value that goes by the name of personal data, of a credential or of a part of a request, or a field that is on no list. It also refuses a text written to stdout or stderr without the log layer, a log macro under another name, `#[instrument]` with arguments or results, a derived `Debug` that shows a credential, a dropped cause where a dependency is called, and a debug level in the values below `deploy/`.
3. The log format writes the value of a listed field only and scrubs every text: e-mail addresses, IP addresses, phone numbers, tokens, headers, credentials in URLs, query strings, named values such as `token: x`, and values that PostgreSQL or a JSON decoder repeats become `[REDACTED]`. It reads the first 4,000 characters of a text and writes at most 2,000.
4. The test `log_leaks.rs`, with `gateway_pipeline/leaks.rs` and `gateway_rate_limit/faults.rs` for an upstream, a panic and Valkey, starts the real binary, sends markers as every kind of personal value and credential, and fails when a marker appears in the log as text, percent-encoded, in base64 or as SHA-256.

A new field needs a review: add its name to `crates/service/src/telemetry/fields.rs` only when no client can put personal data into it.

### Finding the cause of a failure

Log a failure once, where the cause is known, with `shared_logging::log_failure!`. These filters answer the usual questions:

```sh
docker compose logs --no-log-prefix app | jq -c 'select(.level == "ERROR")'
docker compose logs --no-log-prefix app | jq -c 'select(.dependency == "database" and ."error.kind" != null)'
```

`error.kind` is one of `timeout`, `connection_refused`, `connection_lost`, `unavailable`, `tls`, `authentication`, `permission_denied`, `not_found`, `conflict`, `invalid_data`, `rejected`, `overloaded`, `canceled`, `configuration`, `panic`, `invariant_broken` and `other`.

The operations of the gateway, by the first word:

| `operation` | `dependency` | What failed |
| --- | --- | --- |
| `upstream.forward`, `upstream.upgrade` | `upstream` | one attempt to reach a service, with `target_service`, `attempt` and `duration_ms`; the client got 502, 503 or 504 when no attempt was left |
| `request.read_body`, `connection.*` | `client` | the caller stopped sending, or its connection failed |
| `rate_limit.check` | `cache` | Valkey did not answer; the local limiter decided |
| `policy.*`, `freshness.*`, `anti_entropy.check` | `message_broker`, `database`, `upstream` or `process` | the policy did not reach this pod, or its age could not be proved |
| `kafka.*`, `user_events.*` | `message_broker`, `database` or `process` | a call to the brokers, or the consumer of the user events |
| `outbox.*`, `singleton.*`, `database.connect`, `audit.*`, `bulk_operation.*` | `database` or `process` | the store of the policy |
| `kubernetes.*` | `kubernetes` | the watch of the endpoints, the pod list or a token review |
| `router.ready`, `subgraph.mask`, `subscription.send`, `supergraph.*` | `upstream`, `process` or `file_system` | federation |
| `access_log.*` | `log_store`, `file_system` or `process` | the access log was not written, pushed or read |
| `tls.reload_certificate`, `jwt_keys.reload`, `test_traffic.load` | `file_system` or `process` | a mounted file that changed and cannot be used |
| `health.probe` | the failed dependency | `GET /api/health` answered 500 |

### Request ids

The header is `x-request-id`. An inbound value is accepted when it is a UUID in its usual form of 36 characters; any other value is dropped and a UUID is generated, because the id is in every log line of the request and a client must not write a text of its own there. The id is echoed on every response, including 404, 405, panic and timeout responses, and it is the field `request_id` of every log line of the request, also of the lines written inside a span the request opened. To follow one request:

```sh
docker compose logs --no-log-prefix app | jq -c 'select(.request_id == "<id>")'
```

A client that reports a problem should quote the `x-request-id` of the response; the bug-report template asks for it.

## Metrics

Story 16.2 (NFR-20, NFR-27). Every metric is a `tracing` event that carries a `metric` field and the reading in one named field; the registry of the process folds those events into series, whatever their target and level (`LOG_LEVEL` filters the JSON log only, never a metric), and renders them in the Prometheus text format (`text/plain; version=0.0.4`):

- the gateway serves the text on `GET /metrics` of the probe listener (`GATEWAY_PROBE_LISTEN`), beside `/ping` and `/internal/ready`;
- `iam-control` serves it on `GET /metrics` of its listener, outside `/api`, so the route is in neither contract snapshot (`.github/openapi-spec/spec.yaml`, `.github/graphql-spec/spec`).

Each process renders the metrics of its own plane and nothing else. A counter or histogram without labels reads zero before its first event; a gauge, and a metric with labels, has no sample before the first event that feeds it, so alert on a missing series only for the metrics that every pod reports continuously (`policy_fresh`, `policy_proof_age_seconds`). The registry keeps at most 128 label sets per metric and drops the events of any further set.

A label value is a word of 1 to 64 ASCII letters, digits, `_` or `-` that is not a UUID. Any other value is rendered as `invalid`, so no credential, cookie, GraphQL document, concrete path, subject id or IP address can reach a label, whatever an event carries. A zone label has its dots replaced by underscores. The label names are `reason`, `lane`, `class`, `outcome`, `zone`, `status`, `kind`, `digest`, `derived_hash`, `hash` and `path`; no other field of an event is ever rendered.

| Metric | Type | Labels | Meaning | Alert |
| --- | --- | --- | --- | --- |
| `gateway_residence_seconds` | histogram | none | Time a request spends in the gateway itself: from the accept to the upstream write, plus from the first byte of the upstream to the last byte to the client. A response that never ends (a stream) reports nothing. | p99 above 1 ms for 10 minutes (NFR-33 target) |
| `gateway_decisions_total` | counter | `reason` | Access decisions of the gateway. | no fixed threshold; alert on a sudden change in the share of the denial reasons |
| `policy_applied_version` | gauge | none | The policy version of the published snapshot. | a pod behind the highest version of the fleet for longer than `FRESHNESS_HARD_BOUND` |
| `policy_digest_info` | info (value 1) | `digest` | The digest of the published snapshot, as 32 hexadecimal characters. | pods at one `policy_applied_version` that report different digests for 1 minute |
| `policy_derived_hash_info` | info (value 1) | `derived_hash` | The hash of the derived structures of the published snapshot. | pods at one `policy_applied_version` that report different hashes for 1 minute |
| `policy_proof_age_seconds` | gauge | none | Age of the freshness proof of the pod. | warn above half of `FRESHNESS_HARD_BOUND`, page at `FRESHNESS_HARD_BOUND` |
| `policy_fresh` | gauge | `reason` | 1 while the pod is fresh, 0 with the reason it is stale; only the latest reading is kept. | page when 0 for more than 30 seconds on any pod |
| `policy_bootstrap_seconds` | gauge | none | How long the last bootstrap of the policy took. | warn above 30 seconds |
| `token_memo_hit_ratio` | gauge | none | Share of token resolutions that the memos answered without verifying the token. | warn below 0.9 for 15 minutes |
| `graphql_document_cache_hit_ratio` | gauge | none | Share of GraphQL document lookups that the cache answered. | warn below 0.8 for 15 minutes |
| `streams_open` | gauge | none | Open WebSocket and SSE streams. | warn at 80% of the capacity that the load test proved |
| `graphql_subscriptions_open` | gauge | none | Open GraphQL subscription operations. | warn at 80% of the capacity that the load test proved |
| `rate_limit_store_degraded` | counter | `reason` | Requests decided by the local limiter because the shared store is degraded. | warn when it grows for 5 minutes |
| `rate_limit_store_latency_seconds` | histogram | `outcome` | Latency of the calls to the rate limit store. | p99 above 5 ms for 10 minutes |
| `access_log_audit_pending` | gauge | none | Audit records that wait for Loki. | above zero for `ACCESS_LOG_AUDIT_MAX_PENDING` |
| `access_log_dropped_total` | counter | `lane`, `class` | Access records that were dropped. | page on any growth of the audit lane, warn on sustained growth of the ordinary lane |
| `upstream_rtt_seconds` | histogram | `zone` | Time from the upstream write to the response headers, by the zone of the endpoint (`unknown` when it reports none). | trend; compare the zones |
| `upstream_cross_zone_ratio` | gauge | none | Share of the upstream attempts that went to another zone than the pod's, over the attempts whose zones are both known. | warn above 0.1 for 15 minutes |
| `gateway_docs_compressions_total` | counter | none | Encodings of the merged `OpenAPI` documents of the docs hosts compressed by the prebuild: one gzip and one br per document built, never one per request (Story 2.8 of issue #27, FR-27). | none; it grows only with the document rebuilds, so growth without a published snapshot change means a request compresses |
| `gateway_docs_builds_total` | counter | none | Builds of the prebuilt merged `OpenAPI` documents of the docs hosts: one per change of the published documents or of the route-table version, off the request path (NFR-18 of issue #27). | none; a build per published version that changes no document means the build key is unstable |
| `gateway_docs_bytes` | gauge | none | The bytes the prebuilt set holds: the document as built and its gzip and br encodings, of every docs host that can be served; the reading is taken at every build, and a host whose document is above 32 MiB adds nothing (NFR-18 of issue #27). | a reading that approaches the memory request of the pod: the documents of the docs hosts are close to the cap |
| `gateway_docs_unavailable_total` | counter | none (a host name is not a safe label value; the error log line of each such build names the host) | Builds that left the document of a docs host not served because it is above the 32 MiB cap or cannot be stored; the host answers 503 `docs_unavailable` until a build fits (ADR 0033). | page when it grows: the merged document of that host is not served |
| `iam_gateway_supergraph_file_writes_total` | counter | `outcome` | Writes of `GATEWAY_SUPERGRAPH_FILE`, the supergraph file of the router sidecar, by outcome (`written` or `failed`); one per change of the supergraph hash, plus one per retry of a failed write (Story 3.9 of issue #27, ADR 0034). | page when `failed` grows for 1 minute: the pod stays unready until a write succeeds |
| `iam_gateway_supergraph_info` | info (value 1) | `hash` | The sha256 of the supergraph the gateway last wrote to the file of its router sidecar, as 64 hexadecimal characters. | pods that report different hashes for 1 minute |
| `iam_gateway_federated_plan_cache_lookups_total` | counter | `outcome` | Lookups of the cache of federated authorization plans, by outcome (`hit` or `miss`): one per request on a federated route that reaches its decision; a miss parses (or reads the document cache) and plans the operation, then stores the plan (Story 8.1 of issue #27). After a snapshot that changes the supergraph or the trusted documents, a background task stores the plan of every operation of every trusted document without counting a lookup, so the first hash request of a registered document counts a hit; documents beyond `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` plans are left to their first request, and the one log entry of the run (`the plans of the trusted documents were precomputed`, a warning when it left documents out) names them in `skipped` (Story 8.2). | a hit share below 50% for 15 minutes under steady traffic: the operations vary more than `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` holds, or the supergraph keeps changing |
| `iam_gateway_federated_plan_cache_evictions_total` | counter | none | Federated authorization plans dropped, least recently used first, because the cache held `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` plans or 64 MiB of approximate plan size, and plans above the whole budget that were never kept (Story 8.1 of issue #27). | a steady rate together with a falling hit share: raise `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`, or look for clients sending many large distinct operations (the byte budget bounds them) |
| `iam_gateway_federated_type_graph_lookups_total` | counter | `outcome` | Lookups of the cache of federated type graphs, one per federated request, per precompute run and per supergraph read: `hit` when the graph of the supergraph hash was built, `miss` when the lookup built it or waited for the build. The graph is parsed once per supergraph hash on a blocking thread, normally by the background task when the snapshot is applied, and the cache keeps the latest two hashes so that requests that still hold the previous snapshot never evict the new graph (NFR-18, NFR-19 of issue #27). | a steady `miss` share on federated requests: the supergraph hash flips between more than two values, or the unreadable supergraph below is being asked for |
| `iam_gateway_federated_type_graph_builds_total` | counter | `outcome` | Parses of a supergraph into a federated type graph, by outcome: `built`, or `unreadable` (the supergraph does not parse; one error log entry names its hash and federated requests are refused until another supergraph is applied). It grows by one per supergraph hash, not per request (NFR-18 of issue #27). | page when `unreadable` grows; builds above one per applied supergraph hash |
| `iam_gateway_federated_requests_total` | counter | `path` | Forwarded requests of federated routes by the path they took (Story 8.6 of issue #27): `router` for the router sidecar, `bypass` for an operation that one subgraph answers alone and that went straight to the upstream its registration binds it to (`GATEWAY_FEDERATION_BYPASS`, default `true`). Only requests that were authorized and handed to the forwarder count; a JSON array (even of one operation), an operation that the router's validation might refuse (an argument its field does not define or of the wrong type, a missing required argument, an unused or undeclared variable, a variable of a list, input object, enum or custom scalar type, an unused fragment, a directive, or one response name for two fields; the gateway decides this once per operation and supergraph hash, with the cached plan), a request whose variable values the router would not coerce to their declared types or whose `variables` are `null` or hold a member the operation does not declare (checked per request against the types the plan keeps), a request with the bypass off and a binding whose upstream the snapshot lacks or serves another catalogue service (logged once per subgraph and policy version as a warning `the binding of a bypassed subgraph cannot be followed ...` with a `reason`) count as `router`. | a `bypass` share that drops to zero while it was steady: look for the warning (a binding to an unknown upstream or to one of another catalogue service) or a changed `GATEWAY_FEDERATION_BYPASS`; errors on `bypass` only point at the bound upstream, not at the router |
| `proxy_header_refused_total` | counter | `reason` | Client addresses that a peer named, in `GATEWAY_CLIENT_ADDRESS_HEADER` or in a Proxy Protocol header, and that the gateway did not take (Story 16.5). | warn when it grows for 5 minutes |
| `tls_reload_failures_total` | counter | none | New certificate files that the gateway could not use; it keeps the last valid pair (Story 16.6). Each broken state counts once. | warn on any growth |
| `outbox_oldest_unpublished_seconds` | gauge | none | Age of the oldest outbox row that the relay has not published, sampled by the leading relay once per second; 0 when nothing waits. | warn above 5 seconds, page above 30 seconds |
| `relay_published_offset` | gauge | none | The highest offset of the last batch that the relay published. | no advance for 60 seconds while `outbox_oldest_unpublished_seconds` is above zero |
| `user_events_consumer_lag_seconds` | histogram | none | How long ago the User service says an applied event happened. | above 2 seconds, page above 10 seconds (NFR-19) |
| `user_events_dead_letters_total` | counter | none | User service events that could not be decoded, or that the handler refused for good (invalid value, refusal of the domain, deterministic PostgreSQL refusal), and were skipped. | page on any growth |
| `user_events_future_clamped_total` | counter | none | User service revocations whose `occurredAt` lay more than 300 seconds (`FUTURE_TOLERANCE`) ahead of the clock; applied with the time clamped to the limit. | investigate clock skew of the User service |
| `revocation_propagation_seconds` | histogram | `status` | Time from the commit of a revocation to its propagation to the gateways. | p99 above 1 second (NFR-19) |
| `anti_entropy_repairs_total` | counter | none | Records that the anti-entropy task published again, and its alerts. | warn on any growth; the alert line names the [runbook](#anti-entropy-alerts) |
| `sync_fence_outcomes_total` | counter | `status` | Outcomes of the synchronous propagation fence. | warn when the share of statuses other than the complete one is above 1% for 15 minutes |
| `access_log_query_seconds` | histogram | `kind`, `outcome` | Duration of the queries of the access log store. | p99 above 2 seconds for 10 minutes |

Duration histograms share the buckets 0.5 ms, 1 ms, 2.5 ms, 5 ms, 10 ms, 25 ms, 50 ms, 0.1 s, 0.25 s, 0.5 s, 1 s, 2.5 s, 5 s, 10 s, 30 s, 60 s and 300 s. The gateway metrics are in the first 31 rows and the control plane metrics in the last 9. To read them locally: `curl -s http://localhost:8081/metrics` on the control plane, and the same path on the probe port of a gateway.

## Shutdown sequence

1. At t = 0 the process receives SIGTERM or SIGINT and logs `shutdown signal received`. The listener closes: new connections are refused within about 10 milliseconds. In-flight requests continue.
2. When the last in-flight request has completed, the process logs `stopped` and exits with status 0. An idle service exits within 2 seconds.
3. At t = `SHUTDOWN_GRACE_PERIOD` (default 10 seconds) with a connection still open, the process logs `grace period elapsed, forcing shutdown` at `WARN`, drops the remaining connections and exits with status 1 within 2 seconds.

An exit status 1 after a deployment therefore means that at least one request was cut off by the end of the grace period. Check the access log for requests that did not log `request completed`, and consider raising `SHUTDOWN_GRACE_PERIOD` or lowering `HTTP_REQUEST_TIMEOUT` (default 10 seconds). A bind failure or runtime failure also exits with status 1 and logs `serve failed`. Status 2 is always an invalid configuration.

Set the orchestrator's termination timeout to at least 15 seconds, so that SIGKILL does not arrive before the grace period ends. The container healthcheck runs `["/app/service", "healthcheck"]` (the image has no shell) every 10 seconds with a timeout of 3 seconds and 3 retries; it probes `/ping` on the address in `APP_HOST` (the loopback address when `APP_HOST` is `0.0.0.0` or `::`, as in the image), so a service bound to one specific address is probed on that address.

The gateway runs from the same image as `service gateway` ([ADR 0015](adr/0015-iam-is-the-api-gateway-split-planes-one-image-two-run-modes.md)): the public listener on `GATEWAY_LISTEN` (TLS 1.3 and 1.2, ALPN `h2` and `http/1.1`, or plain HTTP with `GATEWAY_PLAIN_HTTP=true`), the internal listener on `GATEWAY_INTERNAL_LISTEN`, the decision listener on `GATEWAY_DECISION_LISTEN` (the network policy admits only the namespaces of decision-API callers) and the probe listener on `GATEWAY_PROBE_LISTEN`. It needs no database and starts with `DATABASE_URL` unset. Its container health check is `["/app/service", "healthcheck", "--mode", "gateway"]`, which requests `/ping` on the probe listener (the loopback address when the listener's host is `0.0.0.0` or `::`); with `--probe ready` it requests `/internal/ready` instead, which the compose service `iam-gateway` uses so that its check follows readiness and its router sidecar ([Gateway unready because of its router sidecar](#gateway-unready-because-of-its-router-sidecar)); validate its variables with `service check-config --mode gateway`. A new certificate pair is picked up within a second of the files changing, and an unparsable pair is logged as `gateway certificate reload failed` while the last valid pair stays in force. On SIGTERM or SIGINT it stops accepting, drains for at most `SHUTDOWN_GRACE_PERIOD` and exits with the same codes as `serve`. The public listener serves its requests through the pipeline of Story 10.2: a pod without a published snapshot or without a proof of freshness answers 503 `iam_stale` with `Retry-After: 1`, a request without a route 404, a path that breaks the path rule 400, a missing, invalid, expired or revoked token 401 with `WWW-Authenticate: Bearer`, a caller without the key of the operation 403, and an authorized request is proxied to the upstream of its route. The tokens are verified with `JWT_PUBLIC_KEYS_FILE` and the memo of `TOKEN_MEMO_CAPACITY` and `TOKEN_MEMO_MAX_TTL`, and revocations are read from the snapshot. The public listener bounds every connection (Story 10.9): a header block of at most 16 KiB (431 above it), 10 seconds to send the headers, HTTP/2 `max_concurrent_streams` 128 and `max_header_list_size` 16 KiB, flow-control windows of 256 KiB, at most 64 connections per client address, a connection age of 10 minutes plus or minus 20% (drawn through the `Rng` port) that ends with GOAWAY while in-flight streams finish, and an earlier GOAWAY for a connection above 2,000 requests per second after 2 minutes or above 100,000 requests. A request with both `Content-Length` and `Transfer-Encoding`, with two different `Content-Length` values, or with a path that is not an absolute path of printable characters is answered 400. With `GATEWAY_PROXY_PROTOCOL=true` every connection must start with a Proxy Protocol v2 header, whose client address is the one the limits and `X-Forwarded-For` use; a connection without one is closed. A route flagged `streaming` relays WebSocket upgrades and SSE responses (Story 11.1): the opening request is authorized like any other (403 or 401 before any upgrade), the gateway splices the upgraded connections without parsing frames and relays the event stream unbuffered, without compression and without a response timeout, and every open stream is held in the stream registry under its subject and session with its token expiry, the earliest expiry of the assignments that authorized it and the snapshot version. A stream closes at its token expiry (WebSocket 1008, SSE ended), after `STREAM_IDLE_TIMEOUT` without traffic in either direction (1001), at the earliest assignment expiry when the current snapshot no longer allows it (1008, an assignment expiry produces no policy version), and, because `GOAWAY` never reaches an upgraded connection, when the pod fences or its proof is older than `FRESHNESS_HARD_BOUND` (1013). A subject also holds at most 32 streams, which the per-subject connection cap bounds (429 `connection_limit_exceeded`), and the log event `streams_open` reports the number of open streams. A route flagged both `graphql` and `streaming` carries GraphQL subscriptions over WebSocket (Story 11.3, [ADR 0030](adr/0030-streams-through-the-gateway-websocket-sse-and-graphql-subscriptions.md)): the gateway answers the upgrade itself for the subprotocols `graphql-transport-ws` and `graphql-ws` only (any other is 400 before the upgrade), reads `connection_init` within `GRAPHQL_WS_INIT_TIMEOUT` (silence closes with 4408), takes the token from the upgrade request or else from the `authorization` member of the `connection_init` payload (missing or invalid closes with 4401), authorizes the route on the authenticated principal (denied closes with 4403) and only then opens the upstream WebSocket, forwarding a `connection_init` without `authorization` unless the upstream has `forwardCredentials = true`. Every `subscribe` or `start` message, and every query or mutation sent over the socket, is authorized on every coordinate it selects, the `Subscription` root field included, before it is forwarded; a denial answers its id with an `error` carrying `extensions.code = FORBIDDEN` and the socket stays open. The route decision of the connection and the decision of every operation, allowed or denied, each write one access record like an HTTP request (status 101 for the route, 200 for an operation, the status of the matching HTTP refusal otherwise), and the per-subject rate limits of the route apply once the connection is authenticated and at every operation start, a subject over them being closed with 4429. A batch sent to a route flagged `graphql` and `streaming` is refused 400, since a stream is only served with the one operation that authorized it. A `connection_init` payload member named `authorization` in any letter case is never forwarded as the client sent it: only the gateway's own credential reaches an upstream with `forwardCredentials = true`. Messages are at most 64 KiB and a frame that does not decode closes the socket with 4400. Every open operation is held in the stream registry and decided again like a stream: when a policy version or an assignment expiry denies it the upstream receives `complete` and the client an `error`, and a revoked session or cut-off closes the socket with 4403. The log event `graphql_subscriptions_open` reports the number of open operations. GraphQL over SSE (Story 11.4) is the `graphql-sse` protocol in distinct-connections mode only: a `POST` on a route flagged `graphql` and `streaming` is authorized like any GraphQL request (403 and no stream when a selected field is not held), registered and decided again like a stream, and ends when its subject loses the key; the single-connection mode's `PUT` reservation is answered 405 with `Allow: POST` and reserves nothing. Every stream closes at `min(token expiry, STREAM_MAX_LIFETIME)` (default 1 hour) and a GraphQL socket holds at most `GRAPHQL_WS_MAX_SUBSCRIPTIONS` operations (default 100), the next one being answered with an `error` for its id while the socket stays open. Shutdown is two steps (Story 15.2, FR-86). The preStop hook is an `exec` of `["/app/service", "drain"]`, which calls `GET /internal/drain` on the probe listener over loopback (the image has no shell, and a `sleep` hook could not signal the process): the gateway answers only the peers `127.0.0.1` and `::1` (403 for any other, readiness unchanged), makes `/internal/ready` answer 503 at once, sends `GOAWAY` and `Connection: close` on existing connections, keeps serving connections that still arrive and answers after `DRAIN_PROPAGATION_DELAY` (default 45 seconds, an estimate of the endpoint removal and NLB deregistration), so set `terminationGracePeriodSeconds` above `DRAIN_PROPAGATION_DELAY` plus `SHUTDOWN_GRACE_PERIOD`. `service drain` exits 0 on 200, 2 for an invalid `DRAIN_PROPAGATION_DELAY` and 1 otherwise. On SIGTERM the gateway then stops accepting, sends `GOAWAY` again, lets in-flight requests finish within `SHUTDOWN_GRACE_PERIOD` (default 20 seconds), closes WebSockets with 1001, ends SSE streams and completes GraphQL subscriptions, each at a moment drawn through the `Rng` port within 5 seconds (within half the grace period when that is shorter), stops the Kafka tail (there are no offsets to commit), flushes both log lanes, waits for the Loki acknowledgement of the audit lane and exits 0, or 1 when a request outlived the grace period. Start it locally with `docker compose --profile gateway up iam-gateway`.

A route flagged `graphql` (Story 10.8) accepts `POST` with `Content-Type: application/json` only: any other method is answered 405 with `Allow: POST`, any other content type 415, and a body above the limit of the route (64 KiB by default, 6 MiB on the seeded IAM GraphQL route) 413. The envelope may hold only `query`, `operationName`, `variables` and `extensions`; a repeated member, an empty `query`, `extensions.persistedQuery` (except on a federated route, see below), `documentId`, `queryId` or `id` is answered 400 `/problems/malformed_graphql_request`, and a JSON array is a batch of at most 10 operations. On a route flagged `federated` (Story 7.5 of issue #27) an envelope may name a trusted document with `{"extensions":{"persistedQuery":{"version":1,"sha256Hash":"<sha256>"}}}` in place of `query`: the gateway resolves the hash from its snapshot, authorizes the registered document and forwards a body whose `query` is that document, without the extension; an unknown hash is answered 400 `/problems/persisted_query_not_found`, a `query` that differs from the registered document 400 `/problems/malformed_graphql_request`, and an inline document on a route flagged `trustedDocumentsOnly` 403 `/problems/trusted_document_required`, each before anything is forwarded. The gateway authorizes every coordinate that the documents select (introspection needs `gql:{service}:__introspection`), all or nothing, and forwards the original bytes, or the rewritten body once a persisted query was resolved. On a federated route that body goes to the router sidecar, unless the request holds one operation that one subgraph answers alone and the snapshot binds that subgraph to a gateway upstream: then, while `GATEWAY_FEDERATION_BYPASS` is `true` (the default), it goes to that upstream at the bound path with the router's header propagation, and `iam_gateway_federated_requests_total{path}` tells the two paths apart (Story 8.6 of issue #27). A GraphQL route forwards no query string to the upstream at all, whatever it holds (`query=` with a leading space, `query[]=`, `QUERY=` and every other spelling that an upstream framework may normalise into an operation parameter): operations travel in the body only, and a REST route keeps forwarding its query string unchanged. A subject may cause `GRAPHQL_PARSE_MISSES_PER_SECOND` cache misses and have `GRAPHQL_PARSE_BYTES_PER_SECOND` bytes parsed per second, otherwise it is answered 429; documents above 8 KB are parsed on the blocking pool (`max_blocking_threads` 16). The hit ratio of the document cache is the metric event `graphql_document_cache_hit_ratio`.

Every decision of the gateway, on the public listener and on the decision listener, produces one access record (Story 14.1, FR-50) with the fields `decision_id`, `occurred_at`, `method`, `host` (`invalid` when the header is no name of a host), `route_id`, `route_template`, `status`, `upstream` (for a federated operation that bypassed the router, the subgraph's bound upstream that answered it), `subgraph` (that subgraph, only on such a record), `latency_us`, `bytes_in`, `bytes_out`, `request_id`, `subject_id`, `subject_kind`, `decision`, `reason`, `permission_key` or `denied`, `project_id`, `policy_version` and `client_network` (the /24 or /48 network of the client); a record never holds a client address, a token, a digest of one, a cookie, a GraphQL document or a concrete path. A record goes to exactly one lane: the audit lane takes every denial, every decision on an always-audit or sensitive key and every wildcard allow, and the ordinary lane takes the rest, where allows are sampled at `LOG_ALLOW_SAMPLE_RATE`. The request path sends the record to a bounded channel of `LOG_CHANNEL_CAPACITY` records with a send that never waits, and a dedicated writer thread writes the ordinary lane as JSON lines to stdout; a full channel drops the record and counts it in the metric event `access_log_dropped_total` by lane and class, and no decision changes. For both lanes a second, short line goes to stdout for [the archive](#the-archive-of-access-decisions) (Story 16.15). On the clusters (`ACCESS_LOG_STORE=victorialogs`) both lanes go to stdout in full, the log collector stores them, nothing is acknowledged, and a request on an always-audit or sensitive key is refused only when the queue of the gateway is full or its writer stands still ([ADR 0038](adr/0038-victorialogs-as-the-access-log-store.md)). With `ACCESS_LOG_STORE=loki` the full record of the audit lane is pushed to Loki and not written to stdout (Story 14.2, FR-50, NFR-24): `LokiPushAccessLogSink` pushes batches to `LOKI_PUSH_URL` (`/loki/api/v1/push`, `X-Scope-OrgID` from `LOKI_TENANT_ID`) every `ACCESS_LOG_AUDIT_FLUSH_INTERVAL` or at 1 MiB, with the labels `app`, `env`, `lane`, `decision` and `upstream` and the structured metadata `subject_id`, `decision_id`, `request_id`, `route_id`, `status`, `reason`, `policy_version` and `subject_kind`, and the writer counts only the batches that Loki acknowledged (a 2xx answer). Audit-or-deny with `loki`: while the oldest unacknowledged audit record has waited longer than `ACCESS_LOG_AUDIT_MAX_PENDING`, or the audit lane is full, a request on an always-audit or sensitive key is answered 503 `audit_unavailable` with `Retry-After: 1`, requests on other keys are still served, and their audit-lane records are dropped and counted in `access_log_dropped_total`; the metric event `access_log_audit_pending` carries the number of audit records that wait for Loki, so an alert on it that stays above zero for `ACCESS_LOG_AUDIT_MAX_PENDING` warns before audited requests are refused ([ADR 0019](adr/0019-security-audit-log-and-access-decision-log.md)). Beyond the budget of its class in `LOG_CLASS_BUDGETS`, the writer emits one aggregate record per second, route, status and reason with the number of records it stands for. Every decision is counted in the metric event `gateway_decisions_total` by reason.

## Docs hosts and the merged OpenAPI document

Stories 2.5 to 2.8 of issue #27 ([ADR 0033](adr/0033-merged-openapi-document-served-by-the-gateway.md)). On every host listed in `GATEWAY_DOCS_HOSTS` (comma-separated, empty by default, so no host is a docs host until it is set) the public listener answers every path below `/api/docs` itself, anonymously, after the freshness check and the per-IP guard and before the route lookup: `GET` and `HEAD /api/docs/openapi.json` with the merged `OpenAPI` 3.1 document of that host, `/api/docs` with the vendored Swagger UI viewer and `/api/docs/{*file}` with its assets. On every other host these paths route through the route table as before.

- Prebuilt. The document of each docs host is built off the request path whenever a published snapshot changes the published `OpenAPI` documents or the route table, from the operations that a route of that host covers, and swapped in at once. No request builds a document.
- Precompressed. Each document is stored with its gzip and br encodings, built with it; a request receives the representation that its `Accept-Encoding` picks, with `Vary: Accept-Encoding`, a strong sha256 `ETag` per representation, `Cache-Control: no-cache` and 304 when `If-None-Match` matches. The metric `gateway_docs_compressions_total` grows by two per document built and never per request.
- Diagnostics. A document above 32 MiB is never served: the gateway logs `the merged OpenAPI document is above the size cap and is not served` at `ERROR` with the host. A service document that is not JSON is logged as a warning and left out, and references that the merged document leaves unresolved are logged per host and service.

| Answer | Problem type | When |
| --- | --- | --- |
| 503 with `Retry-After: 1` | `/problems/docs_unavailable` | the document of the request's snapshot is still being built, or it is above 32 MiB |
| 503 with `Retry-After: 1` | `/problems/iam_stale` | the pod has no published snapshot or no proof of freshness |
| 429 with `Retry-After` | `/problems/rate_limited` | the client address is over the per-IP limit of the public listener |
| 405 with `Allow: GET, HEAD` | `about:blank` | any other method below `/api/docs` |
| 404 | `about:blank` | an unknown viewer file below `/api/docs/` |

## The federated route and its router sidecar

Epics 5, 7 and 8 of issue #27 ([ADR 0034](adr/0034-federation-router-composition-and-authorization-of-federated-requests.md)); the contract for service teams is [Federation for service teams](federation-for-service-teams.md). A route flagged `federated` carries the one GraphQL endpoint of the federated graph. A request flows in this order:

1. The public listener runs the pipeline of every route: freshness (503 `iam_stale`), the route match, authentication (401), the rate limits (429) and the GraphQL envelope rules of the route (405, 415, 413, 400).
2. A persisted-query hash is resolved to its trusted document from the snapshot (Story 7.5).
3. The gateway authorizes every coordinate of the documents against the supergraph of its snapshot, all or nothing, with the cached plan of the operation (`GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY`, Stories 8.1 and 8.2).
4. An allowed request goes to the router sidecar at `GATEWAY_ROUTER_URL` over the loopback with the protocol of `GATEWAY_ROUTER_PROTOCOL` (pooled keep-alive HTTP/1.1 by default, `h2c` when set), whatever protocol the route's upstream names, or, for an operation that one bound subgraph answers alone and while `GATEWAY_FEDERATION_BYPASS` is `true`, straight to that subgraph's gateway upstream (Story 8.6); the metric `iam_gateway_federated_requests_total{path}` tells the two paths apart.
5. The router plans the operation over the supergraph file and calls the subgraphs; the gateway compresses its response once, at the edge, from `GATEWAY_COMPRESSION_MIN_BYTES` (Story 8.8).

### Settings

Every variable is described in full in [`docs/environment.md`](environment.md); the values below are the defaults of the binary.

| Variable | Default | Compose and Kubernetes | Purpose |
| --- | --- | --- | --- |
| `GATEWAY_SUPERGRAPH_FILE` | none: no file is written | `/supergraph/supergraph.graphql` on the volume shared with the router | the file the gateway writes the supergraph of its snapshot to, by a temporary file renamed over it |
| `GATEWAY_ROUTER_URL` | none: federated routes answer 502 | `http://127.0.0.1:4000` | the router sidecar; only a loopback host is accepted |
| `GATEWAY_ROUTER_READY_PATH` | `GET /readiness` | `GET /readiness` | the router route that startup and readiness also require to answer 2xx |
| `GATEWAY_ROUTER_POOL_IDLE` | `32` | `32` | the most idle connections per host that the router hop keeps (Story 9.2) |
| `GATEWAY_ROUTER_PROTOCOL` | `http1` | `http1` | the protocol of the router hop, `http1` or `h2c` (Story 9.2) |
| `GATEWAY_FEDERATED_PLAN_CACHE_CAPACITY` | `10000` | `10000` | the most authorization plans kept, within 64 MiB |
| `GATEWAY_COMPRESSION_MIN_BYTES` | `1024` | `1024` | the smallest federated response compressed at the edge |
| `GATEWAY_FEDERATION_BYPASS` | `true` | `true` | whether single-subgraph operations skip the router |
| `IAM_GATEWAY_HEALTHCHECK_PROBE` (compose only) | `ready` | | `live` makes the healthcheck of `iam-gateway` request `/ping` instead of `/internal/ready`, for a stack without a control plane |
| `IAM_GATEWAY_ROUTER_URL` (compose only) | `http://127.0.0.1:4000` | | the `GATEWAY_ROUTER_URL` of `iam-gateway`; an empty value names no router |

### Seed the federated route

`scripts/federation-seed.sh` seeds the federated graph of the local stack through the management API, as a platform administrator (`IAM_ADMIN_TOKEN`): the stub subgraph's SDL activated as service `stub`, the subgraph registrations of `iam` and `stub` (which compose the supergraph the gateway writes to the router's file), the upstream `federation-router` of the reserved service `federation`, the federated route `POST /graphql` of `FEDERATION_SEED_HOST` (default `localhost`) on that upstream, and a reader role. Every step can run again. Start the stack and run it as [The federated graph on the local stack](federation-for-service-teams.md#the-federated-graph-on-the-local-stack) shows; the end-to-end job `federation-e2e-tests` of `tests.yml` runs it before the `@federation` scenarios. In a cluster, the platform team makes the same requests: register each subgraph with its routing URL, create the upstream of the router and the federated route.

### Refusals of the federated route

Every refusal is `application/problem+json` and is decided before anything is forwarded, except the 502 and 504 of the hop itself.

| Answer | Problem type | When |
| --- | --- | --- |
| 400 | `/problems/malformed_graphql_request` | an envelope outside the GraphQL route rules, a malformed `persistedQuery`, or a `query` that differs from the registered document of its hash |
| 400 | `/problems/persisted_query_not_found` | a hash that names no trusted document |
| 401 | `about:blank` | no valid token (`WWW-Authenticate: Bearer`); the router is not called |
| 403 | `/problems/trusted_document_required` | an inline `query` on a route flagged `trustedDocumentsOnly` |
| 403 | `/problems/permission_missing` | a selected coordinate whose `gql:{owner}:{Type}.{field}` key the caller does not hold |
| 403 | `/problems/unknown_operation` | a field the supergraph does not define, `_entities` or `_service`, a subscription, or any request to a federated route also flagged `streaming` |
| 403 | `/problems/unknown_service` | the snapshot holds no supergraph yet |
| 405 (`Allow: POST`), 413, 415 | `about:blank` | a method other than `POST`, a body above the limit of the route, a content type other than `application/json` |
| 429 with `Retry-After` | `/problems/rate_limited` | the rate limits of the route |
| 502 | `about:blank` | no `GATEWAY_ROUTER_URL`, or the router (or the bound upstream of a bypassed request) cannot be reached |
| 503 | `/problems/iam_stale` | the pod is not fresh |
| 504 | `about:blank` | the router or the bound upstream did not answer within the timeouts |

The management endpoints added by the issue refuse with these types besides the common ones (401, 403, `/problems/validation-failed` 422): a GraphQL activation, retirement or subgraph registration whose subgraphs do not compose answers 422 `/problems/supergraph-composition-failed` with the broken rules in `errors`; a new trusted document beyond 10,000 answers 409 `/problems/trusted-document-limit`; the deletion of an upstream that subgraph registrations are bound to answers 409 `/problems/bound-to-subgraph` naming them.

### Supergraph diagnostics

The gateway writes the supergraph of each snapshot whose hash changed and retries a failed write every second. `iam_gateway_supergraph_info{hash}` carries the sha256 of the supergraph it last wrote (pods that report different hashes for a minute disagree on the graph), and `iam_gateway_supergraph_file_writes_total{outcome}` counts the writes (`written`, `failed`; page when `failed` grows for a minute, because the pod stays unready until a write succeeds). The log names each write: `the supergraph file of the router was written`, `the supergraph file of the router holds this supergraph` when the file already matched, and `the supergraph file of the router could not be written; the pod is not ready until a write succeeds` at `ERROR`. The router logs `supergraph loaded successfully` when it serves a new file and keeps the last good supergraph when a file is invalid. An unready router keeps the pod out of rotation: see [Gateway unready because of its router sidecar](#gateway-unready-because-of-its-router-sidecar).

### The router hop transport

Story 9.2 of issue #27 (FR-28, NFR-17). The spike of Hive Router found no Unix-domain-socket listener, so `GATEWAY_ROUTER_URL` accepts no `unix:` form and the hop stays on pooled loopback TCP; a non-loopback host still stops the gateway with a configuration error. Two settings tune the hop: `GATEWAY_ROUTER_PROTOCOL` (`http1`, the default, or `h2c`) and `GATEWAY_ROUTER_POOL_IDLE` (the most idle connections per host the pool keeps, 32 by default). Compose sets `http1` and `32` explicitly. Requests that arrive one after another reuse one connection, so the router accepts no more connections than the pool holds; the integration test `a_hundred_requests_answer_the_same_over_http_1_1_and_h2c_within_the_pool` sends 100 federated requests over each protocol to a fake router and compares the answers and the connections accepted. A router that cannot be reached answers 502 `application/problem+json` and the gateway is not ready.

Measured: the time of one federated request through the in-process pipeline (authentication, authorization and the hop) to a fake router on loopback, measured as wall time around the call, 5000 sequential requests after 1000 warm-up requests, two runs per protocol, a debug build on a busy 4-core development machine. The pipeline cost is the same for both protocols, so the difference is the hop. These are relative numbers, not capacity figures; the load tests of Story 9.4 measure the real router.

| Protocol | Run | p50 | p99 |
| --- | --- | --- | --- |
| `http1` | 1 | 0.88 ms | 1.55 ms |
| `http1` | 2 | 1.30 ms | 2.40 ms |
| `h2c` | 1 | 2.33 ms | 3.90 ms |
| `h2c` | 2 | 1.81 ms | 3.26 ms |

Chosen: `http1`. For one request after another over a single loopback connection, h2c was slower in both runs (its framing and stream setup cost more than a keep-alive HTTP/1.1 exchange), and the real router has not been shown to accept h2c on its listener, so `h2c` is not set in compose or Kubernetes; try it only after checking the router image accepts prior-knowledge HTTP/2 and re-measuring with the real router under concurrent load, where multiplexing may pay off.

With the real router (Story 9.4), over `http1` and the release image, the hop added 0.47 to 0.52 ms at p50 and at most 1.09 ms at p99 to a query the stub subgraph answers alone, against the same query through the router bypass, at the smoke rate; see [Router hop, bypass and pod memory under load](#router-hop-bypass-and-pod-memory-under-load).

### Loopback only

The router listens on `127.0.0.1:4000` in the gateway's network namespace (`network_mode: service:iam-gateway` in compose, the pod's namespace in Kubernetes): it publishes no port, no Service selects it and no network policy opens ingress for it, and the gateway refuses a `GATEWAY_ROUTER_URL` whose host is not a loopback address. Readiness is gated on it (Story 5.7): with `GATEWAY_ROUTER_URL` set, `/internal/startup` and `/internal/ready` also need the router to answer `GATEWAY_ROUTER_READY_PATH` with 2xx within 500 ms, while `/ping` never asks it.

### The router image: pin, rebuild and scan

The router image is `deploy/federation-router/Dockerfile` (Story 5.6): the binary of the upstream image pinned by tag and digest in its `ROUTER_IMAGE` argument (`ghcr.io/graphql-hive/router:0.3.25@sha256:47fdbbf1…`) copied onto the service's distroless base, running as `65532:65532`. The `image-scan` job of `security.yml` builds it and scans it with `make image-scan IMAGE_TO_SCAN=<image>` against the same zero HIGH and CRITICAL bar as the service image. To move to another router release: read the new release's index digest with `docker buildx imagetools inspect ghcr.io/graphql-hive/router:<version>`, change `ROUTER_IMAGE` and the version labels of the Dockerfile, check `router.config.yaml` against the new release's configuration (the router refuses unknown keys), then build and scan locally:

```bash
docker build deploy/federation-router -t federation-router:local
make image-scan IMAGE_TO_SCAN=federation-router:local
```

Publishing and the digest pin of the deployed image are in [The federation router sidecar in Kubernetes](#the-federation-router-sidecar-in-kubernetes).

### Router-to-subgraph connections and zones

Story 9.3 of issue #27. `deploy/federation-router/router.config.yaml` is the configuration of the router for every deployment. Its `traffic_shaping` block sets:

| Key | Value | Why |
| --- | --- | --- |
| `http_client_mode` | `shared` | one client and one pool for every worker, so a subgraph sees the fewest connections |
| `max_connections_per_host` | `100` | requests in flight per subgraph host (the router default, stated) |
| `router.keep_alive` | `120s` | above the 90 s idle timeout of the gateway's pooled connections to the router (its HTTP client's default), so the gateway, not the router, closes an idle connection; the router's default of 5 s closed connections the client then reused (spike `docs/spikes/27-federation-router.md`) |
| `all.request_timeout` | `10s` | one subgraph request; the route timeout bounds the whole request |
| `all.pool_idle_timeout` | `50s` | an idle subgraph connection is closed; subgraph servers keep idle connections open longer |
| `all.tcp_keepalive` | `30s` | a vanished subgraph pod is noticed in about 2 minutes |
| `all.max_connection_age` | `5m` | a busy connection is retired, so the pool spreads over new subgraph pods and reaches the router's zone once a pod is ready there |
| `all.allow_only_http2` | `false` | HTTP/1.1 to every subgraph: a subgraph registration declares no protocol |

HTTP/2 is switched on per subgraph only, for a subgraph whose team declares that it serves h2c (the `protocol: h2c` of its gateway upstream): add `traffic_shaping.subgraphs.<subgraph name>.allow_only_http2: true` to the file and roll out. The router then never falls back to HTTP/1.1 for that subgraph, so a wrong declaration fails every request to it. The keys were checked against the source of `hive-router/v0.3.25` and by running the router image with the file (`GET /health` and `GET /readiness` 200 with a placeholder supergraph; an unknown key under `traffic_shaping.all` exits 1 with `unknown field`).

Zones: on a cluster with more than one zone every subgraph Service must set `trafficDistribution: PreferClose` ([Performance rules](federation-for-service-teams.md#performance-rules)): kube-proxy then sends the router's connections to a ready pod of the router's own zone when that zone has one, and to any pod otherwise. The field needs Kubernetes 1.31 or later (beta and on by default from 1.31, GA from 1.33, alpha behind the feature gate `ServiceTrafficDistribution` in 1.30); an older API server drops it silently and the Service balances over every zone, so read the field back after applying. Run at least one pod of each subgraph per zone of the gateway, or the router of a zone without one crosses zones.

### Router hop, bypass and pod memory under load

Story 9.4 of issue #27 (NFR-16, NFR-17, NFR-20). The `gateway-federation` scenario sends four variants of federated requests ([Load testing](load-testing.md#the-gateway-scenarios)): `router`, a query over both subgraphs; `stub-bypass`, a query the stub answers alone, through the router bypass; `stub-router`, the same query sent to the second gateway `iam-gateway-nobypass` (`GATEWAY_FEDERATION_BYPASS=false`), so through its router; and `trusted-document`, the persisted-query hash of a registered document over both subgraphs. The runner fails a smoke run whose `stub-router` p99 exceeds the `stub-bypass` p99 by more than `routerHop.smoke.threshold` (5 ms).

- Date: 2026-12-06. Commit: `4b45649` plus the change of this story, which touches only the load scenario, its runner and seed, the workflow and documents (production image `s94load-app:prod` built from a clean `git archive` of `4b45649`, release profile with fat LTO and one codegen unit; router image of `deploy/federation-router/Dockerfile`).
- Machine: 4-core, 8-thread laptop CPU (Intel i7-1165G7), Linux; the development project and other agents' builds ran beside the measurement project (load average 3 to 5), and k6 ran on the same host (`--network host`).
- Stack: the isolated compose project `s94load` from `docker-compose.yml` and `docker-compose.federation-e2e.yml` with the profile `gateway`, the services published on loopback ports of their own; the job `gateway-smoke-load-tests` set up by hand: `iam-bootstrap --admin-service load-admin --iam-host iam.load.test`, `scripts/ci/gateway-load-seed.sh`, then both gateways with their routers (`cpus: 1`, so `http.workers: container` started 1 worker, logged as `workers_count: 1`).
- Memory: the cgroup of each container sampled once a second during the runs (`docker stats` and `memory.stat` of cgroup v2), and the cgroup's `memory.peak` over the container's life. "Anonymous" is the resident anonymous memory (`anon`, the process heap without the page cache of the binary); "peak" is `memory.peak`, which includes the page cache and so is the higher bound.

Three smoke runs (20 rps for 10 s: 18 federated iterations a second, 6 of them `router` and 4 of each other variant, and 2 merged-document requests), each with 0 dropped iterations and every check passed:

| Run | `router` p50 / p99 (ms) | `stub-bypass` p50 / p99 (ms) | `stub-router` p50 / p99 (ms) | `trusted-document` p50 / p99 (ms) | Router hop: p99 difference (ms) | All federated p99 (ms), budget 150 | Merged document p99 (ms), budget 50 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 5.74 / 28.26 | 1.09 / 2.21 | 1.61 / 2.48 | 5.53 / 10.90 | 0.27 | 12.74 | 0.92 |
| 2 | 6.01 / 26.48 | 1.13 / 3.44 | 1.61 / 3.07 | 5.49 / 19.45 | -0.37 | 18.16 | 1.25 |
| 3 | 5.43 / 33.63 | 1.04 / 2.04 | 1.51 / 3.13 | 5.30 / 14.84 | 1.09 | 17.67 | 0.78 |

The router hop costs about 0.5 ms at p50 (1.51 to 1.61 ms against 1.04 to 1.13 ms) and at most 1.09 ms at p99, within the 5 ms budget of NFR-17 with room for a slower CI runner; the spike measured up to 4.6 ms added at p99 for a router in front of subgraph stubs (`docs/spikes/27-federation-router.md`), so the budget stays 5 ms and is not tightened. The variants over both subgraphs take about 5.5 ms at p50 because the router also calls IAM's subgraph, whose answer reads PostgreSQL; their p99 is that subgraph's tail. A trusted document costs no more than the same document inline. One `average` run of the scenario (200 rps for 120 s, 24,041 requests, 0 dropped, every check passed) measured p99 45.42 ms (`stub-bypass`) and 45.75 ms (`stub-router`), so the hop stays below 1 ms at ten times the smoke rate; the medians of about 42 ms there are queueing in the single-threaded stub subgraph and in IAM, not in the gateway or the router. `gateway-proxy`, which calls no federated route, kept its smoke p99 at 3.89 ms against its 50 ms budget (NFR-20).

Memory and CPU of the containers over the three smoke runs, the `gateway-proxy` smoke run and the `average` run:

| Container | Anonymous at start (MiB) | Anonymous, highest (MiB) | `docker stats`, highest (MiB) | `memory.peak` (MiB) | CPU at 200 rps | Request / limit after Story 9.5 |
| --- | --- | --- | --- | --- | --- | --- |
| `federation-router` (beside the gateway with the bypass) | 9.9 | 11.5 | 18.7 | 19.2 | 7 % of one CPU on average, 10.5 % at most | 128 / 256 MiB |
| `federation-router-nobypass` | 9.9 | 10.4 | 36.3 | 36.9 | 2 % on average | 128 / 256 MiB |
| `iam-gateway` | 37.0 | 39.2 | 41.8 | 46.3 | 10 % on average, 15 % at most | see [Gateway pod sizing](#gateway-pod-sizing) |
| `iam-gateway-nobypass` | 37.1 | 40.9 | 43.0 | 45.4 | 4 % on average | |

The router's highest figure, 19.2 MiB with its page cache, is 15 % of its 128 MiB request (NFR-16); `federation-router-nobypass` shows more page cache because its image layers were read again, not more heap. With the small policy of the load seed the gateway stayed at 46.3 MiB at most, below the owner's target of about 64 MiB requested and 128 MiB as the limit; the gateway's memory grows with the number of users in its policy snapshot, which the next paragraphs measure.

The gateway at the documented policy size of NFR-38 (1,000,000 users) was measured twice:

- In process: a scratch copy of the measurement test `crates/authorization/iam/infrastructure/src/policy_snapshot/builder/tests/size.rs` (not committed; debug build, system allocator) rebuilt a snapshot of 100,000 and of 1,000,000 synthetic users, each with two global assignments over 50 roles. The snapshot's own accounting (`accounted_bytes`) was 51.4 MB and 512.7 MB, linear at about 513 bytes per user; the resident memory of the process grew by 119 MB and 1,085 MB over the rebuild, with a further 40 MB and 406 MB at its peak.
- In the release gateway: the same 1,000,000 users (two of 50 roles each, 2,000,000 rows) were written to `iam_user_roles` of the measurement project's database and republished with `POST /api/policy-resyncs` (1,000,077 records); both gateways then bootstrapped from the state topic. Steady, they held 1,209 and 1,231 MiB of anonymous memory (1.18 to 1.20 GiB, against 37 MiB with the small policy: about 1.2 KiB per user); a clean restart of `iam-gateway-nobypass` peaked at 1,654 MiB of anonymous memory (1.62 GiB) during its bootstrap, `memory.peak` 2,009.5 MiB with the page cache, and the gateway was ready 32 s after the restart.

Its bounded caches were nearly empty in that run and add, when full, at most 64 MiB of analysed GraphQL documents (`DOCUMENT_CACHE_BYTES`), 64 MiB of federated authorization plans and about 80 MB of token identities (200,000 entries of about 400 bytes, the estimate of the IAM plan): about 0.2 GiB. The gateway's need at 1,000,000 users is therefore about 1.85 GiB (1.62 GiB at the bootstrap peak plus the caches), and the 2 GiB request and limit leave about 8 % on top of it: the measurement does not support lowering them at that size. The snapshot itself is also far above the 12.5 % bound of NFR-38: 513 MB accounted (25 % of 2 GiB) and about 1.17 GiB resident, against the estimate of 170 to 220 MB. Both are open items for the owner (see [Gateway pod sizing](#gateway-pod-sizing)).

Two side findings of this run, not fixed by this story: the `POST /api/policy-resyncs` of 1,000,000 users computed its digest inside the request for 95 s, so it answers 503 at the default `HTTP_REQUEST_TIMEOUT` of 10 s (the measurement raised it for `app`); and the runner then published about 260 to 370 records per second, not the configured 2,000, because each chunk of 1,000 lists the whole inventory again (about 2.5 to 3.7 s a chunk; the whole resync took about 65 minutes). After the resync both gateways were healthy by their compose healthcheck but answered 503 `iam_stale` with a freshness proof that kept ageing (`reason: aged`) for the 4 minutes observed, also after a new write, so the latency of the variants at 1,000,000 users was not measured.

## The federation router sidecar in Kubernetes

Story 9.1 of issue #27 ([ADR 0034](adr/0034-federation-router-composition-and-authorization-of-federated-requests.md)). The chart runs no router yet ([helm-chart.md](helm-chart.md#what-the-chart-does-not-render)). What follows describes the sidecar in the manifests for EKS that this repository had until 2026-12-27 (Git history, commit `d17feea`), as the design for the day when it does. There every gateway pod carries its own Hive Router, as the compose service `federation-router` does next to `iam-gateway`:

- Native sidecar. The router is the init container `federation-router` with `restartPolicy: Always`: it starts before the gateway container, the kubelet restarts it whenever it exits, and on termination it receives SIGTERM only after the gateway container has drained and exited, so federated requests in flight keep their router. The router has no kubelet probes, because the kubelet probes the pod IP and the router listens on the loopback only: the gateway's startup and readiness probes require the router's readiness, so a pod whose router is not ready leaves the load balancer, but nothing restarts a router that hangs without exiting. Such a pod stays unready (`/internal/ready` 503 on the probe listener while `/ping` answers 200); delete the pod (`kubectl delete pod <pod>`) and the Deployment replaces it. Native sidecars (the `SidecarContainers` feature) are beta and on by default from Kubernetes 1.29 and GA from 1.33, so the cluster must run 1.29 or later (EKS 1.29 or later); 1.28 needs the feature gate on every API server and kubelet. An older API server drops the field, and the router then becomes an ordinary init container that never ends, so every pod stays in `Init`.
- Start order. The init container `supergraph-placeholder` (the pinned `python:3.15-alpine` digest of the compose step `federation-supergraph-init`) first writes a placeholder to the `emptyDir` volume `supergraph` (in memory, `sizeLimit` 32Mi) when no file is there, because the router exits when its supergraph file does not exist at start. The router then starts unready (`GET /readiness` 503) and the gateway container starts right after it; the gateway writes the supergraph of its snapshot to `GATEWAY_SUPERGRAPH_FILE` (`/supergraph/supergraph.graphql`, read-write for the gateway, read-only for the router), and the router serves it within its 1 s poll interval.
- Loopback only. The router reads a ConfigMap, which carries `deploy/federation-router/router.config.yaml` unchanged (mounted with `subPath`, so a change takes a rollout), and listens on `127.0.0.1:4000`: it declares no container port, no Service selects it and the NetworkPolicies open no ingress for it. The gateway reaches it at `GATEWAY_ROUTER_URL` `http://127.0.0.1:4000`.
- Readiness. A native sidecar's readiness counts toward the pod's `Ready` condition like a regular container's. The kubelet runs its probes against the pod IP, which a loopback listener never answers, so the router has no kubelet probes of its own and counts as ready while it runs. The effective gate is the gateway's: with `GATEWAY_ROUTER_URL` set, its `startupProbe` and `readinessProbe` (`/internal/startup`, `/internal/ready` on port 9092) also require the router to answer `GET /readiness` (`GATEWAY_ROUTER_READY_PATH`) with 2xx over the loopback (Story 5.7, [Gateway unready because of its router sidecar](#gateway-unready-because-of-its-router-sidecar)). A pod whose router has no supergraph, is down or answers slower than 500 ms is therefore not `Ready` and the NLB and the Services take it out of rotation; startup of the gateway container also waits for the router, within its 300 s startup budget. A router that exits is restarted by the kubelet (with its back-off); a router that keeps running but never answers is not restarted automatically: its pod stays unready, and `kubectl -n api-gateway delete pod <pod>` replaces it.
- Hardening and resources. Both init containers run as `65532:65532` with a read-only root file system, every capability dropped and no privilege escalation. The router requests 250m CPU and 128 MiB and is limited to 1 CPU and 256 MiB; the CPU limit sets its HTTP workers (`http.workers: container`, one per CPU of the limit). Story 9.5 sized the router and the gateway from the measurements of Story 9.4; see [Gateway pod sizing](#gateway-pod-sizing).
- Egress. The router shares the gateway's network namespace, so the egress policy of the gateway is its egress too: the IAM subgraph on the `iam-control` pods on 8081 (the container port behind the Service `iam-control`) and the subgraphs in the namespaces labelled `vilnacrm.io/iam-role=upstream`, whose ingress policies must admit the gateway pods.
- Image. The router runs `ghcr.io/vilnacrm-org/api-gateway-service-federation-router`, the image of `deploy/federation-router/Dockerfile` (the pinned upstream router binary on the service's distroless base, Story 5.6), tagged with the release version of the service image `ghcr.io/vilnacrm-org/api-gateway-service`. No workflow of this repository publishes images yet (image publishing is a governance follow-up of [Repository settings](repository-settings.md#governance-follow-ups)): the release publishes both images from the release tag, for example `docker buildx build --push -t ghcr.io/vilnacrm-org/api-gateway-service-federation-router:<version> deploy/federation-router`, scans them with `make image-scan IMAGE_TO_SCAN=<image>`, reads each digest with `docker buildx imagetools inspect <image>` and deploys both as `<image>:<version>@sha256:<digest>`. The manifests reference the tag only, like the service image, because a digest exists only once the image is published.

### Gateway pod sizing

Story 9.5 of issue #27 (FR-33, NFR-15, NFR-16), from the measurements of [Router hop, bypass and pod memory under load](#router-hop-bypass-and-pod-memory-under-load) and the owner's decisions of 2026-12-04: the gateway's memory goes to the measured need at the documented policy size plus headroom, and both containers get CPU limits with their worker counts matched to them. For the gateway pod this supersedes the no-CPU-limit rule of [ADR 0031](adr/0031-first-release-sizing-and-deferred-large-fleet-mechanisms.md) (NFR-39 of the IAM plan); the memory decision is open, see below.

| Container | CPU request | CPU limit | Workers | Memory request = limit | Basis |
| --- | --- | --- | --- | --- | --- |
| `gateway` | 1 | 2 | `TOKIO_WORKER_THREADS=2`, the CPU limit | 2 GiB (unchanged) | 10 % of a CPU at about 140 federated and 20 document requests per second (ADR 0031 expects about 170 rps per pod at the 1,000 rps peak), and one core for about 30 s while it bootstraps 1,000,000 users; memory 1.62 GiB at the bootstrap peak and 1.18 GiB steady with 1,000,000 users, plus up to about 0.2 GiB of bounded caches, so about 1.85 GiB of need and 8 % headroom |
| `federation-router` (native sidecar) | 250m | 1 | `http.workers: container`, 1 worker (the router logs `workers_count: 1`) | 128 MiB / 256 MiB | at most 19.2 MiB (`memory.peak`, 11.5 MiB anonymous) and 11 % of a CPU at 200 rps with IAM's and the stub's supergraph; the 128 MiB request leaves room for a supergraph and plan cache six times larger, the 256 MiB limit for twice that |
| `supergraph-placeholder` (init, runs once) | 10m | none | | 32 MiB / 64 MiB | a Python one-liner that writes one file |

- Workers equal the CPU limit, so the runtime never keeps more workers busy than the quota can run at once: change `TOKIO_WORKER_THREADS` together with the gateway's `limits.cpu`, and the router's limit only in whole CPUs (`http.workers: container` reads the limit). A CPU limit throttles a container that uses more than its quota in a 100 ms period; watch `container_cpu_cfs_throttled_periods_total` of both containers and raise the limit (and the workers with it) if it grows while the HorizontalPodAutoscaler is not yet scaling out.
- The pod requests 1.25 CPU (1 + 0.25). The HorizontalPodAutoscaler of those manifests divides the pod's CPU use by that sum, so its target is 40 %: it scales out at 0.5 CPU per pod, the point that 50 % of the gateway's request set before the sidecar. It still keeps 6 to 9 pods, the PodDisruptionBudget keeps `maxUnavailable: 1` and the topology spread keeps `topology.kubernetes.io/zone` with `maxSkew` 1.
- Memory stays 2 GiB, request equal to limit. The owner's decision asked to lower it to the measured need at the documented policy size of 1,000,000 users plus headroom, and that need is about 1.85 GiB, so no lower value has headroom. The owner's target of about 64 MiB requested and 128 MiB as the limit holds only for a small policy (46.3 MiB at most with the load seed). Owner decision needed: keep 2 GiB for the documented size, or record a smaller documented policy size and size from the per-user cost below. The measured snapshot is also above the 12.5 % bound of NFR-38 at 1,000,000 users, which is the trigger of the deferred two-tier cache for assignments in ADR 0031.
- Per-user cost, for a policy whose size is known: about 1.65 KiB per user at the bootstrap peak (1,654 MiB at 1,000,000 users less the 37 MiB of the small policy), plus about 0.25 GiB for the process and its full caches, plus 15 % headroom: 100,000 users need about 0.47 GiB (512 MiB), 250,000 about 0.75 GiB (768 MiB), 500,000 about 1.2 GiB (1.25 GiB) and 1,000,000 about 2.1 GiB, which the 2 GiB limit already falls short of by about 0.1 GiB at the 15 % rate. These are measurements on the compose host with two global assignments per user over 50 roles; more assignments per user, scoped assignments or more distinct role sets add to them, and the EKS run of Story 16.7 (test T13) replaces them.

## Platform resources

The platform creates Kafka, Valkey, the log store and the log collector. The chart declares what it expects of them ([helm-chart.md](helm-chart.md)), and [platform-requests.md](platform-requests.md) lists what is still open.

- The gateway client reads `rediss://` and `rediss+sentinel://` URLs and trusts the authority of `RATE_LIMIT_STORE_CA_FILE`. A Sentinel user with its own ACL needs the permission for the command `ROLE`.
- The startup gates of FR-72 only detect drift. A topic whose configuration breaks a rule is fixed by correcting the `KafkaTopic` resource, never by relaxing `KAFKA_CONFIG_GATES` outside `dev` and `test`, and never by choosing `single-broker` on a platform that has three brokers.
- The collector reads the gateway's standard output, so the kubelet rotates the log file under it. The default of `containerLogMaxSize`, 10Mi, can rotate a busy pod's file between two reads and lose lines.

## Toolchain update procedure

The Rust toolchain version is held in three places. `make validate-invariants` fails when they differ, and all three are protected configuration:

| Place | What it holds |
| --- | --- |
| `rust-toolchain.toml` | the channel, for every local and CI build |
| `Dockerfile` | the tag (and digest) of the builder image, a literal `FROM` reference |
| `Cargo.toml` | `rust-version` in `[workspace.package]` |

Dependabot opens one pull request for the toolchain file and one for the images. Do not merge them separately: each leaves the three places unequal and fails the invariant gate.

1. Create one branch from `main`.
2. Take the toolchain change of the Dependabot toolchain pull request and the builder-image change (tag and digest) of the Docker pull request, and set `rust-version` to the same version. Close both Dependabot pull requests when yours is open.
3. Review `make/tool-versions.mk` for the new toolchain (see the next section), because Dependabot cannot update that file.
4. Run `make ci`. Fix new compiler or clippy findings; do not weaken a lint or add a suppression to pass.
5. Open one pull request, title `chore(#<issue>): update Rust to <version>`, and ask a maintainer to add the label `approved-config-change`. The change-control job fails without it because the files are protected.
6. Merge with squash. Releases are not triggered by a `chore` commit.

## Tool-version review

Every tool the Make targets and the scripts use has its version, or its image reference with tag and digest, in `make/tool-versions.mk`. Dependabot cannot update this file, so a maintainer reviews it with each toolchain update and at least once a quarter.

CI installs the cargo tools with `taiki-e/install-action`, pinned by commit, with `fallback: none`. A version may therefore be raised only to a version that the file `manifests/<tool>.json` of the pinned install action lists. The pinned commit lists every cargo tool at its pinned version, and `typos` up to 1.52.0.

1. Look up the newest release of the tool and read `manifests/<tool>.json` at the pinned action commit.
2. If the newer version is listed, change it in `make/tool-versions.mk` and in every `tool:` entry of the workflows. `make validate-invariants` fails when a `tool:` entry differs from the file.
3. If it is not listed, first bump the install action (a pull request that changes the pin and its tag comment), then raise the tool.
4. For an image, take the tag and the digest from the registry and keep both in the reference.
5. Run `make ci` and open a pull request with the label `approved-config-change`.

## First measurements

These tables record what the first runs cost, so that later changes can be judged against them. The local values were entered by Story 10.5; the hosted-runner values are those of the first complete pipeline run, on commit `db7fe08` of the bootstrap pull request on 2026-11-11, of the first run of the scheduled workflow on `main`, on commit `3e0bd3e` on 2026-11-11, of a dispatch of that workflow on the branch of the follow-up pull request #2, on commit `027e1f1` on 2026-11-11, of the first warm pull-request runs, on commits `e9eef29` and `95547ba9506b6e54d04747203b1a1a06ba693904` of pull request #2 on 2026-11-12, and of a second dispatch of the scheduled workflow on that branch, on commit `da5ea9c` on 2026-11-12 (run 43151995703). No documentation-only pull request has run yet: its duration (budget 5 minutes) is an estimate, below.

Conditions of the local runs, 2026-11-11: a virtual machine with 4 vCPUs, 15 GB of memory and Linux 6.18, a fresh clone in a temporary directory (project name `service-clone`), no build directory and no compiler cache. Cargo ran with `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_DEV_DEBUG=0` and everything else at its default. The hosted jobs use the same two settings: the pull-request jobs that run cargo on the runner receive both from the toolchain action (`actions-rust-lang/setup-rust-toolchain` sets them), and the scheduled clean-clone job `clean-bootstrap-ci`, which does not use that action, sets both in the `env` of its workflow. The pinned tools were already installed on the machine, so `make bootstrap` did not compile them. Both container images were built beforehand from the same commit and the runs used `BUILD_IMAGE=0`, so the image builds are not part of any duration below. The development image had been built earlier the same day, and its inputs (`make/tool-versions.mk`, `scripts/install-tools.sh`, `scripts/install-bats.sh` and the base image) had not changed since. The machine was shared with other work (load average 3.84 at the start of `make bootstrap`). The commit is `d152806`.

Local runs, on that machine:

| Command | Date | Duration | Budget of the PRD | Budget met | Notes |
| --- | --- | --- | --- | --- | --- |
| `make bootstrap` | 2026-11-11 | 116 s (1 min 56 s) | `GET /ping` within 15 minutes | yes, without tool and image builds (see the conditions) | clean clone, no build directory; `GET /ping` answered 200 right after the command returned; it compiled no tool and built no image (see the conditions) |
| `make ci` | 2026-11-11 | 1482 s (24 min 42 s) | within 45 minutes on 4 vCPUs | yes, without the production image build (see the conditions) | after `make bootstrap`, cold build directory; exit 0, 297 Bats tests, all `ok`; stages below |
| `make start` | 2026-11-11 | 12 s | within 60 s with images and cache present | yes | after the `make ci` run, images and build output present, the stack stopped before |
| `make ci base_ref=HEAD` (Story 10.4, for comparison) | 2026-11-11 | 1575 s (26 min 15 s) | within 45 minutes on 4 vCPUs | yes | warm compiler cache and build directory in the working tree, commit `ecbca71`, 295 Bats tests; this run is not comparable with the cold run above: it used other cargo settings and ran beside other work |
| `make mutation-tests` (Story 9.3, all 8 shards, one after the other) | 2026-11-11 | 339 s to 1146 s per shard, see below | none | not applicable | 665 mutants: 409 caught, 256 unviable, none missed or timed out |
| `npx --yes @devcontainers/cli@0.90.0 build`, the two features of `.devcontainer/devcontainer.json` only (partial) | 2026-11-11 | 79 s | none | not applicable | partial evidence: `build` was replaced by a development image built earlier on this machine (plus the network settings the machine needs), so only the two feature layers were built; common-utils 2.7.1 created the user `dev` (uid and gid 1000, groups `dev` and `docker`) and docker-in-docker 4.1.3 with `moby: false` installed Docker 29.9.3, Compose v2.40.3 and buildx v0.39.0 on Debian trixie; the first full build of the committed definition, by the job `devcontainer-build` of the scheduled run on commit `3e0bd3e` (below), failed in the common-utils feature, which this run did not show because the kernel setting `fs.protected_regular` is 0 on this machine; the build of the fixed definition passed on a hosted runner (run 43119953189, below) |

The budgets are the ones of the PRD. All three are met by the local runs; no budget, threshold or timeout was changed. The local runs are not a measurement of a cold hosted runner: they excluded the installation of the tools and both image builds (see the conditions). The hosted runs of commit `db7fe08` measured the two image builds, each in a job that starts without any cache (the image caches are saved on `main` only, and `main` had not run these workflows):

| Part excluded locally | Hosted job and step | Duration |
| --- | --- | --- |
| cold build of the development image | `Bats: surface`, build step 16:29:11Z to 16:32:05Z | 2 min 54 s |
| cold build of the production image | `Smoke load tests`, build step 16:28:40Z to 16:32:40Z | 4 min 0 s |

Estimate for a cold hosted runner, from these figures and the local runs (a sum of figures from two machines with 4 vCPUs each, not a measurement): `make bootstrap` about 116 s plus 2 min 54 s, that is about 4 min 50 s, plus the installation of the pinned tools, which no run has measured (budget 15 minutes); `make ci` about 24 min 42 s plus 4 min 0 s, that is about 28 min 42 s (budget 45 minutes). The first run of the scheduled job `clean-bootstrap-ci`, which runs both commands on a clean clone on a hosted runner, measured them and confirms the budgets of both (see the scheduled run below).

Stages of the `make ci` run, from the timestamps of the log (the stage that was running was sampled every 2 s, so each boundary is accurate to about 2 s):

| Stage | Duration |
| --- | --- |
| 1 `ci-preflight` | 50 s |
| 2 `ci-static-analysis` | 3 min 53 s |
| 3 `ci-tests` | 3 min 11 s |
| 4 `ci-contracts` | 28 s |
| 5 `ci-mutation` | 2 s (empty diff, no mutants) |
| 6 `ci-delivery` | 54 s |
| 7 `ci-cli` | 15 min 24 s |
| Total | 24 min 42 s (1482 s) |

The six Bats groups run one after the other inside stage 7, files in alphabetical order. The duration of a test is the time between its result line and the one before it, so the first test of a file also carries its `setup_file`. Each file belongs to the group of its `file_tags` line.

| Group | Tests | Duration |
| --- | --- | --- |
| `surface` | 78 | 6 min 9 s |
| `repository` | 144 | 3 min 0 s |
| `load` | 24 | 2 min 22 s |
| `tests` | 16 | 1 min 53 s |
| `quality` | 24 | 1 min 5 s |
| `contracts` | 11 | 57 s |
| Total | 297 | 15 min 26 s |

The sum is two seconds above the stage because the first Bats line is counted from the start of the command.

Mutation run of Story 9.3 on commit `3650cd4`, on the same machine with its own PostgreSQL and LocalStack, the shards run one after the other with the mutation slot of the machine: 665 mutants in 8 shards of 84 (the last one 77), all of them tested, none missed, none timed out. The duration of a shard from its start to its exit, which includes waiting for a free slot and the unmutated baseline build of the shard itself (339 s for the first shard, falling to 11 s for the last as the build directory warmed):

| Shard | Mutants | Caught | Unviable | Duration |
| --- | --- | --- | --- | --- |
| 0/8 | 84 | 47 | 37 | 1146 s |
| 1/8 | 84 | 38 | 46 | 819 s |
| 2/8 | 84 | 30 | 54 | 556 s |
| 3/8 | 84 | 58 | 26 | 358 s |
| 4/8 | 84 | 30 | 54 | 371 s |
| 5/8 | 84 | 70 | 14 | 433 s |
| 6/8 | 84 | 70 | 14 | 339 s |
| 7/8 | 77 | 66 | 11 | 375 s |

On the bootstrap pull request the hosted workflow counts 697 mutants for commit `d152806` (every file is new against `main`, which holds only the root commit) and divides them into shards of 150, which gives 5 shards. The 665 mutants above belong to the earlier commit `3650cd4`. The durations on 2026-11-11 for commit `d152806` are in the table of the pull-request jobs below. The planning job divides the mutants into shards of 150 (at least 1 and at most 8 shards); that divisor was not changed. The mean time per mutant was not computed: the local shards waited for slots and shared the machine, so a mean from them would not be a stable figure for the divisor.

Smoke load test: the `health` profile ran inside `make ci` (stage 6) with a p99 of 14.79 ms against the budget of 500 ms that `tests/Load/config.json.dist` held at the time of the run. The budget shipped since then is 50 ms, derived from the hosted-runner measurements; a p99 of 14.79 ms is within it (see `docs/load-testing.md`).

Pull-request jobs on a hosted runner, commit `db7fe08` of the bootstrap pull request, 2026-11-11, from the start and end times of the latest check run of each name. No Rust or image cache was restored, because the caches are saved on `main` only, so these are cold figures:

| Job | Date | Duration | Notes |
| --- | --- | --- | --- |
| `format-check` | 2026-11-11 | 17 s | check `Formatting check` |
| `static-analysis` | 2026-11-11 | 2 min 11 s | check `Static analysis` |
| `tests` | 2026-11-11 | 4 min 6 s | check `Tests and coverage` |
| `e2e-tests` | 2026-11-11 | 2 min 38 s | check `End-to-end tests` |
| `mutation-shard` (longest shard) | 2026-11-11 | 11 min 46 s | shard 1/5 of commit `db7fe08`; the other four took 6 min 0 s, 7 min 18 s, 8 min 37 s and 9 min 8 s. Earlier, on commit `d152806`, shard 1/5 took 15 min 32 s and the other four 5 min 28 s, 7 min 32 s, 7 min 49 s and 9 min 0 s |
| `bats-group` (longest group) | 2026-11-11 | 10 min 19 s | group `surface`, which includes the cold build of the development image (2 min 54 s); the other groups took 9 min 0 s (`contracts`), 8 min 38 s (`load`), 7 min 2 s (`tests`), 4 min 41 s (`quality`) and 3 min 56 s (`repository`) |
| `schemathesis` | 2026-11-11 | 4 min 34 s | check `Schemathesis` |
| `smoke-load-tests` | 2026-11-11 | 5 min 21 s | check `Smoke load tests`, which includes the cold build of the production image (4 min 0 s) |
| `image-scan` | 2026-11-11 | 5 min 30 s | check `Production-image scan` |
| `docs-check` | 2026-11-11 | 1 min 41 s | check `Documentation drift` |

The whole pull request on that commit: the first check started at 16:28:08Z, the last check other than the mutation check (`Makefile tests (Bats)`) ended at 16:39:01Z, 10 min 53 s later, and the mutation check (`Mutation tests`) ended at 16:43:53Z, 15 min 45 s after the first start. This is within the cold budget of 40 minutes, the mutation check apart, and within the 45 minutes per shard of the mutation check; the Bats requirement of 20 minutes, read per group because the six groups are separate jobs, is met by the longest group with 10 min 19 s.

The warm budget of 20 minutes was measured on pull request #2, the first pull request after the push of `3e0bd3e` to `main` had saved the caches. The figures come from the check suites and check runs of each commit (GitHub API, `commits/<sha>/check-suites` and `commits/<sha>/check-runs`). The push time is the creation time of the first check suite of the commit, and the end is the end of the last of the 36 required checks of `docs/repository-settings.md`. All 36 ran on both commits. `Protected configuration` failed on both, because the pull request changes protected files and carries no `approved-config-change` label yet; that is the gate working, and its time counts like that of any other check.

| Commit | Date | Push (first check suite) | Last required check | Duration | Budget met | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| `e9eef29` | 2026-11-12 | 00:29:14Z; the first check started at 00:29:21Z | `Makefile tests (Bats)`, 00:38:14Z | 9 min 0 s | yes (20 minutes) | warm: the toolchain steps restored the entries saved by the push of `3e0bd3e` with `full match: true` (for example `v0-rust-tests-...` in `Tests and coverage` and `v0-rust-mutation-...` in `Mutation shard 0/1`); 50 check runs: 47 jobs of the seven pull-request workflows, 2 code-scanning results and the skipped review bot; the mutation check `Mutation tests` was among them and ended at 00:33:37Z (4 min 23 s), so the figure is the same with and without it; the longest job was `Bats: surface` (8 min 39 s), the first recorded exception of NFR40 |
| `95547ba9506b6e54d04747203b1a1a06ba693904` | 2026-11-12 | 01:16:22Z; the first check started at 01:16:29Z | `Makefile tests (Bats)`, 01:25:43Z | 9 min 21 s | yes (20 minutes) | partly warm: this commit renamed the shared keys `mutation-in-place` and `bats-tests-in-place`, under which nothing was saved yet (`No cache found.`), so `Mutation shard 0/1` and `Bats: tests` ran cold; `Mutation tests` ended at 01:21:09Z (4 min 47 s); the longest job was again `Bats: surface` (9 min 1 s); 50 check runs, as above |

Estimate for a documentation-only pull request (budget 5 minutes), not a measurement. It describes the jobs before 2026-12-26; today three `Changes (...)` jobs fewer, `Security policy`, `Repository checks` and `Change control` run. When the change detection gives `code=false`, only the seven `Changes (...)` jobs, `Secrets scan`, `Repository invariants`, `Documentation drift`, `Repository lint`, `Pull-request title` and `Protected configuration` run. The aggregators `Mutation tests` and `Makefile tests (Bats)` pass as soon as their skipped jobs are resolved, and every other job is skipped. These jobs do the same work for a documentation-only change as for a code change. On the two commits above the longest of them took 49 s and 44 s (`Repository lint`), and the last of them ended 57 s (`e9eef29`) and 52 s (`95547ba9506b6e54d04747203b1a1a06ba693904`) after the push. `Changes (Tests)` ended 12 s after the push on both, and each aggregator started 2 to 3 s after its last need and took 3 to 4 s. A documentation-only pull request should therefore complete in about 1 minute, if runners are as available as on these runs. The first documentation-only pull request after the merge replaces this estimate with its measurement.

Scheduled run on a hosted runner: run 43107219243 of the workflow `Scheduled verification`, started by hand (`workflow_dispatch`) on `main` after the merge of the bootstrap pull request, commit `3e0bd3e`, 2026-11-11, on GitHub-hosted runners with the label `ubuntu-24.04`. The job `Clean bootstrap and make ci` (`clean-bootstrap-ci`) restores no cache (its log does not show the number of CPUs of the runner); its `make bootstrap` installed the pinned tools, built the development image and started the stack. Durations from the start and end times of the steps and of the job:

| Step of `clean-bootstrap-ci` | Duration | Budget of the PRD | Budget met | Notes |
| --- | --- | --- | --- | --- |
| `Bootstrap` (`make bootstrap`) | 447 s (7 min 27 s) | `GET /ping` within 15 minutes | yes | the application container reported healthy at the end of the step; its health check sends `GET /ping` |
| `Run every gate` (`make ci`) | 1828 s (30 min 28 s) | within 45 minutes | yes | exit 0, 378 Bats tests, all `ok` |
| `Require a clean working tree` | 0 s (start and end in the same second) | none | not applicable | passed: the two commands left the working tree unchanged |
| the whole job | 2294 s (38 min 14 s) | none | not applicable | from the start to the end of the job |

This run confirms the budgets of NFR35 for `make bootstrap` (15 minutes) and `make ci` (45 minutes) on a hosted runner, from a clean clone with no restored cache and no manual step (NFR34). It did not measure the third budget, `make start` with images and build output present (60 s), which only the local run above measured (12 s). The job therefore has two more steps between `Bootstrap` and `Run every gate`: `Stop the stack` (`make stop`) and `Start the stack and time it`. The second times `make start`, writes `make start: <seconds> s (budget 60 s)` to the job summary and fails above 60 s; the failure summary names either step. Both run before `make ci`, so a dispatch on a branch measures them too, although its `make ci` stops at the configuration guard (see the dispatch below). The next dispatch on the branch measured it on a hosted runner: run 43151995703 of `Scheduled verification` (`workflow_dispatch` on commit `da5ea9c`, 2026-11-12, runner label `ubuntu-24.04`), job `Clean bootstrap and make ci` (job 130963102019): `Bootstrap` 452 s, `Stop the stack` 3 s, and `Start the stack and time it` printed `make start: 12 s (budget 60 s)`. The third budget of NFR35 is met on a hosted runner as well. The job then stopped at `validate-configuration`, as every dispatch on that branch does (see below).

The mutation shards of the same run ran `make mutation-tests` over the whole workspace in 5 shards; every shard and the job `Mutation tests` passed: 699 mutants, 459 caught, 240 unviable, none missed or timed out. The duration is that of the job:

| Shard | Mutants | Caught | Unviable | Duration |
| --- | --- | --- | --- | --- |
| 0/5 | 140 | 58 | 82 | 9 min 17 s |
| 1/5 | 140 | 92 | 48 | 15 min 36 s |
| 2/5 | 140 | 72 | 68 | 7 min 6 s |
| 3/5 | 140 | 116 | 24 | 8 min 46 s |
| 4/5 | 139 | 121 | 18 | 8 min 19 s |

The job `Development container build` (`devcontainer-build`) of the same run failed after 2 min 55 s. The `dev` stage of the `Dockerfile` built; the common-utils feature then stopped with `/home/dev/.bashrc: Permission denied`, because the `dev` stage gave the home directory the sticky bit and the runner's kernel refuses root an append to a file of another user in such a directory (`fs.protected_regular`). The `Dockerfile` now gives the home directory mode `0777` without the sticky bit, and the build of the fixed definition passed on a hosted runner (run 43119953189, below).

Dispatch on the branch of pull request #2: run 43119953189 of `Scheduled verification`, started by hand (`workflow_dispatch`) on commit `027e1f1`, 2026-11-11, runner label `ubuntu-24.04`. Durations from the start and end times of the jobs and steps:

| Job | Duration | Result | Notes |
| --- | --- | --- | --- |
| `Development container build` (job 130857597533) | 2 min 55 s (175 s), of which the build step 2 min 51 s | passed | FR95 and FR118 for the build: the devcontainers CLI 0.90.0 built the `dev` stage of the `Dockerfile` (the tool installation `[dev 5/6]` 109.5 s; `[dev 6/6]` now gives `/home/dev` mode `0777`) and both features, common-utils in 16.8 s (`useradd` warns that `/home/dev` exists; no error) and docker-in-docker in 13.6 s (`docker-in-docker-debian script has completed!`); last line `{"outcome":"success",...}` |
| `Clean bootstrap and make ci` | 8 min 23 s | failed, as expected on a branch | `Bootstrap` passed in 472 s (7 min 52 s), within the 15 minutes of NFR35; `make ci` stopped after 11 s at `validate-configuration`: the guard compares the branch with `main`, where 13 protected files differ, and a dispatch carries no pull-request label (`[FAIL] Configuration validation failed`, `Approve with the label approved-config-change`); this is the guard working, not a defect |
| `Mutation shard 0/5` to `Mutation shard 4/5`, `Mutation tests` | 7 min 26 s to 15 min 54 s per shard | passed | over the whole workspace |
| `Security gates` | 2 min 24 s | passed | |
| `Code scanning (rust)`, `Code scanning (actions)` | 9 min 30 s, 52 s | passed | |

Since that run the job `devcontainer-build` also starts the container and checks it from inside (FR118). Each check is a step of its own, with its own log under `target/`, and the failure summary names the failing step and shows the end of its log:

1. `npx --yes @devcontainers/cli@0.90.0 up --workspace-folder .` starts the container with the docker-in-docker entry point and runs its `postCreateCommand`, `make install-hooks && make doctor`; the doctor requires `docker info` to answer.
2. `npx --yes @devcontainers/cli@0.90.0 exec --workspace-folder . docker info` reaches the inner container engine.
3. `npx --yes @devcontainers/cli@0.90.0 exec --workspace-folder . make format-check` runs a toolchain target with the pinned toolchain.
4. `npx --yes @devcontainers/cli@0.90.0 exec --workspace-folder . make start-deps` starts the backing services through compose on the inner engine.

The CLI version of every step equals `DEVCONTAINER_CLI_VERSION` of `make/tool-versions.mk` (G31 rule (b)). Run 43119953189 had only the build step. Run 43151995703 (dispatch on commit `da5ea9c`, 2026-11-12, runner label `ubuntu-24.04`), job `Development container build` (job 130963101979), passed every step:

| Step | Duration | Result | Last lines of its log |
| --- | --- | --- | --- |
| Build the development container | 164 s | passed | `{"outcome":"success","imageName":["vsc-rust-service-template-..."],...}` |
| Start the development container (`up`) | 7 s | passed | `Running the postCreateCommand from devcontainer.json...`; the doctor printed `[OK]` for every tool, among them `Docker Engine 29.9.3`, `Docker Compose plugin 2.40.3`, `cargo, toolchain 1.99.1` and `cocogitto 7.0.0`; `{"outcome":"success",...,"remoteUser":"dev","remoteWorkspaceFolder":"/app"}` |
| Reach the container engine inside the container (`docker info`) | under 1 s | passed | `Server Version: 29.9.3` |
| Run a toolchain target inside the container (`make format-check`) | 1 s | passed | `cargo fmt --all --check`, exit 0 |
| Start the backing services through the inner engine (`make start-deps`) | 29 s | passed | `Container app-database-1  Healthy`, `Container app-localstack-1  Healthy` |

This is the hosted proof of FR118: in the container the toolchain targets work and the container engine is reachable.

## Build caches in CI

Every job that compiles Rust code or builds an image restores a cache that a run on `main` saved; pull requests restore and never save (NFR40). Since the pull-request workflows run on a push to `main` only while publishing is switched on, their nightly run saves the caches: a changed lock file is cached the night after its merge. The run records further down are older and name the jobs and keys of their time. NFR40 names four exceptions, numbered as in open item 5 of the delivery document of the planning bundle: (1) the `surface` Bats group, which compiles inside the development container; (2) the weekly `devcontainer-build` job, which builds without a layer cache on purpose; (3) the weekly job `Clean bootstrap and make ci` (`clean-bootstrap-ci`) of `scheduled.yml`, which restores no cache because FR95 and NFR34 require its `make bootstrap` and `make ci` to start from a clean checkout with no restored cache; (4) for the rerun clause, on a rerun of a pull-request commit, the third-party crates that a mutation shard still compiles because its packages need them and the saver on `main` did not build them (see [the package selection](#what-a-restored-cache-cannot-cover-the-package-selection)). Images use the BuildKit layer cache of GitHub (`type=gha`, scopes `prod-image` and `dev-image`, written with `mode=max` on `main` only).

### Rust caches

The toolchain action (`actions-rust-lang/setup-rust-toolchain` 2.0.2) runs `Swatinem/rust-cache` 2.9.3. It caches `target/` and the registry, git checkouts and installed binaries of the cargo home under the key `v0-rust-<cache-shared-key>-Linux-x64-<hash 1>-<hash 2>`. Hash 1 covers the compiler version and every variable whose name starts with `CARGO`, `CC`, `CFLAGS`, `CXX`, `CMAKE` or `RUST`; hash 2 covers the manifests, `Cargo.lock`, `rust-toolchain.toml` and `.cargo/config.toml`. The only restore key is the key without hash 2, matched as a prefix, so a changed lock file restores the previous entry of the same shared key. Before saving, rust-cache removes the build output of the workspace crates and keeps that of the third-party crates.

rust-cache saves nothing when the restore was an exact hit (`Cache up-to-date.`). An entry is therefore never refreshed while the lock file and the toolchain stay the same. When what a saver builds changes, rename its shared key, or the old entry stays in use. For this reason `mutation` became `mutation-in-place` and `bats-tests` became `bats-tests-in-place` when cargo-mutants started building in the checkout. The entries saved under the old names held no build of the dependencies that the in-place builds need.

| Shared key | Saver (on `main`) | Other jobs that restore it |
| --- | --- | --- |
| `check` | `static-analysis` | `code-scanning` (scheduled) |
| `service-checks` | `service-checks` | `repository-checks`, `change-control` |
| `crate-isolation` | `crate-isolation` | none |
| `query-metadata` | `query-metadata` | none |
| `tests` | `tests` | none |
| `e2e` | `e2e-tests` | none |
| `mutation-in-place` | `mutation-shard` with index 1, in `scheduled.yml` | `mutation-plan`, the other shards |
| `bats-<group>`, for the group `tests` `bats-tests-in-place` | `bats-group`, one key per group | none |

The jobs `crate-isolation` (`Crate isolation`) and `query-metadata` (`Persistence query metadata`) of `quality.yml` restored `check` and `service-debug` until pull request #2 and saved nothing. Their commands select other packages, features and targets than the savers of those keys, so they recompiled hundreds of third-party compile units on every run, a rerun of an unchanged commit included (see [the package selection](#what-a-restored-cache-cannot-cover-the-package-selection)). Each now saves a key of its own on `main`, and no other job restores it. The gate step writes its output to `target/crate-isolation.log` or `target/query-metadata.log` (with `set -o pipefail`, so the step keeps the status of the gate), and the step after it, which runs even when the gate failed, prints `Third-party crates compiled: <count>`: the `Compiling` and `Checking` lines without a path, after the colour codes are removed. rust-cache removes the files at the top of `target/` before it saves, so a restored entry never brings an old log back.

Cost against the repository's cache quota of 10 GB: two more entries on `main`, one per key, so the workflows then used 14 Rust cache keys instead of 12. A new entry exists only after a push to `main` has saved it, so its size is to be measured after the merge of pull request #2. The neighbouring entries, as the toolchain step of the two jobs printed when it restored them: `check` `Cache Size: ~422 MB (442408998 B)` and `service-debug` `Cache Size: ~372 MB (390088549 B)` (jobs 131262929871 and 131262929917). If the two new entries are of the same order, they add about 0.8 GB; that is an estimate, not a measurement.

### Mutation testing builds in the checkout

By default cargo-mutants copies the source tree to a scratch directory in the system temporary directory, without `target/` (its option `copy_target` is off by default), and builds there. The restored cache then cannot help: the hosted rerun of an unchanged commit compiled 321 third-party crates in `Mutation shard 0/1`, and the entry it restored, saved by a run on `main` that had also built in a scratch copy, held no dependency build output.

The CI jobs therefore set `MUTANTS_IN_PLACE: '1'`: the `mutation-shard` and `bats-group` jobs of `scheduled.yml`. There, the Bats file `make_tests.bats` passes the value on to its G15 test, because every Bats test unsets the Make variables of the caller. Exactly the value `1` adds `--in-place` to the command of `mutation-tests` and `mutation-tests-diff`, and any other value adds nothing. It is not an argument hook: no other flag can reach cargo-mutants this way, and `make_tests.bats` checks this. cargo-mutants then builds in the checkout and reuses the `target/` that the cache restored. The timeouts do not change, because cargo-mutants derives the test timeout from the baseline test time and sets no build timeout here.

Keep the switch unset locally. In place, cargo-mutants writes each mutant into the source file and writes the original text back after the mutant, also when the build tool fails. The tree is the same at the end, but it is rewritten while the run lasts, and a run killed in between leaves a mutant behind. A property test that a mutant makes fail can also leave a `proptest-regressions/` file next to its source. A scratch copy collects the same file, which every mutant of the run then reads, so the outcomes do not depend on the mode. In place, the file stays in the working tree; the hosted checkout is discarded after the job.

The same selection was run both ways on 2026-11-12 with cargo-mutants 27.1.0: 23 mutants in four files, the fixture function of the G15 test appended to `xtask/src/cli.rs`. Both runs gave 17 caught, 2 missed, 4 unviable and no timeout, with the same outcome for every mutant and status 2 for both. The G15 test of `make_tests.bats` compiled 40 third-party crates in a scratch copy (24.9 s) and none in place with a warm `target/` (16.8 s).

### What a restored cache cannot cover: the package selection

Which third-party crates cargo builds, and with which features, depends on the packages that a command selects. cargo-mutants builds its baseline with `--package` for every package that has a mutant in the shard, and then each mutant with `--package` for its own package. The saver on `main` builds only the selections of its own shard. On the current tree the full run has 701 mutants in 5 shards, and the saver's shard holds the mutants of `health-check-application`, `health-check-domain`, `health-check-infrastructure` and `service`. A pull-request shard whose mutants lie elsewhere still compiles the crates that differ.

The table below gives the third-party compile units of one pull-request shard, counted from the `Compiling` lines without a path. Each count starts from a target directory that holds exactly what the saver builds: its baseline and one build per package, 508 compile units from an empty directory. The commands are the cargo-mutants build commands replayed in a scratch copy of commit `027e1f1` on 2026-11-12.

| Packages with mutants in the shard | Baseline | Per-package builds | Total |
| --- | --- | --- | --- |
| `service` | 0 | 0 | 0 |
| `health-check-domain` | 0 | 0 | 0 |
| `shared-application` | 0 | 0 | 0 |
| `xtask` | 17 | 0 | 17 |
| `shared-domain` | 15 | 0 | 15 |
| `shared-infrastructure` | 15 | 0 | 15 |
| `some-module-application`, `some-module-domain`, `some-module-infrastructure` | 49 | 8, 7, 13 | 77 |
| `service`, `shared-domain` | 13 | 0, 9 | 22 |

Before the switch, every shard compiled every third-party crate of its selection on every run.

A warm-up on the saver does not close the gap. It was measured with every package with mutants built alone, plus the whole workspace: that costs 213 compile units on the saver and raises the build output from 2.80 GB to 4.64 GB. After it, 4 of 9 sampled baselines of two or three packages still compiled 2, 14, 31 and 38 crates, and a shard can select any of the 2047 combinations of the 11 packages with mutants. Unifying features across the workspace needs the unstable `-Zfeature-unification`; stable cargo 1.99.1 ignores `resolver.feature-unification`.

The saver's own selections also go stale. When the mutant count moves the slice boundaries, the saver's shard holds other packages, but its entry is replaced only when the lock file or the toolchain changes.

This gap is the fourth recorded exception of NFR40, for its rerun clause: 0 to 77 third-party compile units per pull-request shard, against 321 to 345 before the switch, and 0 for the selections of the saver itself. A cache saved per pull request would close it, but each entry of about 800 MB would take a share of the repository's cache quota of 10 GB for every pull request and commit, and the quota would evict the entries of `main` that every other job restores.

The same cause made two jobs of `quality.yml` recompile on every run while they restored the entry of another job:

- `Crate isolation` restored `check`. Its saver, `static-analysis`, runs two clippy passes (`cargo clippy --locked --workspace --lib --bins --all-features` and `cargo clippy --locked --workspace --all-targets --all-features`, each followed by its lint options) and `cargo doc --locked --workspace --no-deps --document-private-items`, each over the whole workspace at once, so in each of them cargo builds a third-party crate with the union of the features that all crates of the workspace ask for. `make check-crate-isolation` runs `cargo hack check --workspace --each-feature --locked`, which checks each crate alone, once per feature set of the crate; the crates of the template declare no features of their own, so the hosted log shows one `cargo check --locked` per crate (`running ... on <crate> (1/13)` to `(13/13)`). Cargo resolves features per selection, so a third-party crate is built with the features that this one crate selects, without the other crates and without the dev-dependencies, and each such feature set is a compile unit of its own that the `check` entry does not hold.
- `Persistence query metadata` restored `service-debug`. Its saver, `check-requirements`, builds only the `service` binary. `make validate-sqlx-metadata` runs `cargo sqlx prepare --workspace --check -- --all-targets --all-features --locked`, which also builds the tests and the other targets of every crate, and with them the dev-dependencies, `cucumber` among them, that the `service-debug` entry does not hold.

The third-party compile units of the gate step, counted in the hosted logs as the new count step counts them (the `Compiling` and `Checking` lines without a path, after the colour codes are removed):

| Job | Commit | Restored entry | Third-party compile units |
| --- | --- | --- | --- |
| `Crate isolation` (job 130883700953) | `e9eef29` | `v0-rust-check-...`, `full match: true` | 224 (53 `Compiling`, 171 `Checking`) |
| `Persistence query metadata` (job 130883700960) | `e9eef29` | `v0-rust-service-debug-...`, `full match: true` | 354 (55 `Compiling`, 299 `Checking`) |
| `Crate isolation` (job 131262929871) | `6a9dd24` | the same entry of `check`, `full match: false` | 224 (50 `Compiling`, 174 `Checking`) |
| `Persistence query metadata` (job 131262929917) | `6a9dd24` | the same entry of `service-debug`, `full match: false` | 354 (56 `Compiling`, 298 `Checking`) |

On `e9eef29` the restore was an exact hit, so these are the counts that a rerun of an unchanged commit gave. On `6a9dd24` only `.cargo/config.toml` had changed since the entry was saved (one `[env]` line; no manifest and not `Cargo.lock`), so hash 2 of the key was `24b880c7` against `f2938adc` of the entry and the restore matched by prefix only. The counts are the same: what the two jobs missed was their own selection, not a change of the key files. Unlike the mutation shards, each of the two jobs runs one fixed command on every run, so an entry that the job saves itself holds exactly what that command builds. Since pull request #2, each job saves a key of its own on `main` (see [the Rust caches](#rust-caches)).

### Checking the rerun clause on hosted runners

The proof comes only from hosted logs. In the logs, `<hash>` stands for the two hashes of the key.

On the first run on `main` (nightly or started by hand) after a key was renamed or added:

- `Crate isolation`: toolchain step `No cache found.`. The step after `make check-crate-isolation` prints `Third-party crates compiled: <count>`, with a high count on this cold run. The post step of the toolchain action prints `... Saving cache ...` for `v0-rust-crate-isolation-Linux-x64-<hash>` and the size of the entry.
- `Persistence query metadata`: the same lines for `v0-rust-query-metadata-Linux-x64-<hash>`, after `make validate-sqlx-metadata`.
- `Mutation shard 0/<n>` (index 1), toolchain step: `No cache found.`. The mutation step's command ends in `--shard 0/<n> --in-place`. The step after it prints `Third-party crates compiled by cargo-mutants in this shard: <count>`, with a high count on this cold run. The post step of the toolchain action prints `... Saving cache ...` for `v0-rust-mutation-in-place-Linux-x64-<hash>`. The entry is far larger than the 121,575,024 bytes of the old `mutation` entry. The artifact `mutants-1` has no `Copied source tree` line in `debug.log`, and the `Compiling` lines of `log/baseline.log` name paths in the checkout.
- `Bats: tests`: `No cache found.` for `v0-rust-bats-tests-in-place-Linux-x64-<hash>`, the TAP line `# G15: <count> third-party crates compiled by cargo-mutants (MUTANTS_IN_PLACE=1)`, and `... Saving cache ...` at the end.
- A saver job that fails or is cancelled still saves, unless its restore was an exact hit. The toolchain action passes its default `cache-on-failure: true` to rust-cache, so the post step of rust-cache also runs after a failure, a cancellation or the job timeout (`post-if: success() || env.CACHE_ON_FAILURE == 'true'`). A missed mutant leaves the entry complete, because cargo-mutants tests every mutant before it exits 2. A job that was cancelled or timed out, or whose baseline failed, saves only what it built until then, and an exact hit never refreshes that entry. So check that the first saver run after a rename got to the end. Its mutation step prints the cargo-mutants summary `<count> mutants tested in <time>: ...`, which comes only after the last mutant, and `Bats: tests` prints the TAP line of G15. `Crate isolation` and `Persistence query metadata` got to the end when their gate step passed. If any of these is missing, rename the key again.

On a rerun of an unchanged pull-request commit, started after that run:

- `Crate isolation`: `Restored from cache key "v0-rust-crate-isolation-Linux-x64-<hash>" full match: true.` and `Third-party crates compiled: 0`.
- `Persistence query metadata`: `Restored from cache key "v0-rust-query-metadata-Linux-x64-<hash>" full match: true.` and `Third-party crates compiled: 0`.

On a second run of `scheduled.yml` on `main`, started by hand with the same inputs after that run (`gh workflow run scheduled.yml --ref main`; a manual run always runs both suites):

- `Mutation plan` and every `Mutation shard k/n`: `Restored from cache key "v0-rust-mutation-in-place-Linux-x64-<hash>" full match: true.`. Each shard prints `Third-party crates compiled by cargo-mutants in this shard: 0` when its packages are among the saver's selections. Otherwise it prints the count of the table above for its selection, the same in every run with that selection, because only the shard with index 1 saves an entry. When the first run was green, the second one has no changed code to judge and starts no shard; the next night after a code change shows it then. Do not start the full run for this: it takes days.
- `Bats: tests`: `Restored from cache key "v0-rust-bats-tests-in-place-Linux-x64-<hash>" full match: true.` and `# G15: 0 third-party crates compiled by cargo-mutants (MUTANTS_IN_PLACE=1)`. The G15 selection is the same on every run.

Some of this can be proven on the pull request that introduces the switch, before it is merged:

- The mutation shards run in place: the command ends in `--in-place`, `debug.log` has no `Copied source tree` line, and the paths of `log/baseline.log` lie in the checkout.
- The outcome counts match the earlier run of the same diff.
- The G15 test passes in place: its TAP line shows `MUTANTS_IN_PLACE=1`, and the test checks that the planted file and `git status` are unchanged afterwards.

Recorded on pull request #2, head `95547ba9506b6e54d04747203b1a1a06ba693904` (run 43133361295 of `Tests`, 2026-11-12), before the merge:

- `Mutation shard 0/1` (job 130902830997): the mutation step's command ends in `--shard 0/1 --in-place`. It printed `Found 8 mutants to test` and `8 mutants tested in 3m: 8 caught`: the same 8 mutants of `crates/service/src/config.rs` with the same outcomes as the run of the earlier head `e9eef29` without the switch (job 130883880975, `8 mutants tested in 2m: 8 caught`; no Rust file changed between the two heads). In the artifact `mutants-1`, `debug.log` has no `Copied source tree` line, the `build_dir` of the worker is the checkout, and the `Compiling` lines of `log/baseline.log` name paths in the checkout. The count step printed `Third-party crates compiled by cargo-mutants in this shard: 321`. That is a cold count: the toolchain step found no entry under the new key (`No cache found.`).
- `Bats: tests` (job 130902681311): `No cache found.` for the new key, the TAP line `# G15: 20 third-party crates compiled by cargo-mutants (MUTANTS_IN_PLACE=1)` followed by `ok 13 G15: a function whose tests miss a mutant makes mutation-tests-diff fail with a MISSED line`, and 24 of 24 tests `ok`.

The count 0 on a rerun can be shown only after the merge. Before it, no saved entry has the new names, and pull requests do not save. Caches saved by a push to the pull request's branch are not visible to its `pull_request` runs. Two results are to be filled in after the first runs on `main` have saved the renamed keys: from run `<id>`, the rerun of one unchanged pull-request commit across the pull-request workflows, the count lines of `Crate isolation` and `Persistence query metadata`; from run `<id>` of `scheduled.yml` on `main`, nightly or started by hand, the count line of every shard and the G15 TAP line of `Bats: tests`.

The keys `crate-isolation` and `query-metadata` (pull request #2) are checked the same way, after the merge of pull request #2. Before it, the runs of the pull request find nothing under the two new names (`No cache found.`) and compile the selection of both jobs from nothing, so their count lines show cold counts. Check to run:

1. The first run of `Quality` on `main` after the merge, nightly or started by hand: in `Crate isolation` and `Persistence query metadata`, the gate step passed and the post step of the toolchain action printed `... Saving cache ...` for `v0-rust-crate-isolation-Linux-x64-<hash>` and `v0-rust-query-metadata-Linux-x64-<hash>`, each with its `Cache Size`. Result: to be measured after the merge of pull request #2.
2. The rerun of one unchanged pull-request commit after that run, as in the previous paragraph: both jobs print `Restored from cache key ... full match: true.` and `Third-party crates compiled: 0`. Result: to be measured after the merge of pull request #2.
3. The quota: in the same rerun, every other job that restores a key still restores the entry that `main` saved. A `No cache found.` there means that the quota of 10 GB evicted an entry of `main`. Then the two keys cannot be kept within the quota, and the counts of the table in [the package selection](#what-a-restored-cache-cannot-cover-the-package-selection) are recorded as a fifth exception of NFR40 instead. Result: to be measured after the merge of pull request #2.

## Mutation runtime budget

Every mutant reruns the whole test suite of its crate, and the integration suites of `crates/service` and of the IAM infrastructure crate start the compose Kafka broker. The mutation gate stays attainable only while each mutant, build and suite together, fits the shard limit (NFR-2, section 19 of `specs/8-iam-scaffolding-and-spikes/architecture.md`).

Where the gate runs:

- Every night on `main`, the `Mutation shard k/n` jobs of `scheduled.yml` run `make mutation-tests-diff` against the commit of the last green mutation run, which `scripts/ci/nightly-plan.sh` finds. A night without a new commit runs nothing. After a red or missing night the base stays where it was, so the next night judges that code again and no merged change is left out. A range of more than about 1800 mutants does not fit one night: the run then ends red, the plan job prints a warning, and the base stays. Judge such a range in parts with `make mutation-tests-diff base_ref=<commit>` on a machine without the shard limit, or raise the limits in a pull request. Before 2026-12-26 every pull request and every push ran these jobs for its own change.
- Every week, the same jobs run `make mutation-tests` over the whole workspace. That run does not finish: the workspace has 13,386 mutants (2026-12-26), 120 shards of 45 minutes hold about 1800, and 119 of 120 shards ran into the limit on 2026-12-14.
- By hand, `scheduled.yml` judges the changed code, or the whole workspace with the input `full_mutation`. Run `make mutation-tests-diff` locally before you push a change that needs the answer earlier.

Every shard keeps `timeout-minutes: 45`, the limit of rule (a) of the protected `scripts/check-invariants.sh`, and `.cargo/mutants.toml` is unchanged. The seam check `crates/service/tests/integration/template_seams.rs` (run by `make integration-tests`) fails when the nightly or the weekly step calls another target, when the nightly step is judged against another base, or when the shard timeout changes.

Suite budget: the integration suite of the IAM infrastructure crate and that of `crates/service` each finish in at most 30 seconds on the CI runner, now that the matrix holds 30 mutants per shard (the resize below, approved on 2026-12-03). Every story that adds integration tests to either crate keeps its suite inside the budget before it closes; `make integration-tests` prints the time of each suite.

Shard capacity: the pull request of issue #23 measured 26 to 64 seconds per mutant on the hosted runner (62 s build and 22 s test for a caught mutant of `iam-application`, 39 s for `iam-infrastructure`, 50 s for `service`; unviable mutants 10 to 32 s), so its 4 shards of 122 mutants ran into the 45-minute timeout. 20 shards of at most 30 mutants leave about 75 seconds per mutant after about 8 minutes of set-up and baseline, so one run holds about 600 mutants; the 488 mutants of that pull request take 17 shards of about 30 to 38 minutes each. The pull request of issue #27 changes code with 1693 mutants, which overflows 20 shards: the cap is raised to 60 shards (1800 mutants), each still at most 30 mutants and 45 minutes (request below). A caught mutant of `service` then took about 90 seconds and a shard spent about 14 minutes on set-up and its baseline, so two shards of 30 `service` mutants still ran into the timeout; the matrix now holds 15 mutants per shard and at most 120 shards (1800 mutants), which leaves about 23 minutes of mutants per shard.

Incremental builds: the two mutation steps set `CARGO_INCREMENTAL: '1'`, every other step keeps `'0'`. A mutant changes one function, and without incremental builds the whole crate is compiled for it. Ten mutants of `crates/service`, run in place on 2027-01-01 with 4 build jobs and a warm `target/`, took 38.6 seconds to build on average without incremental builds and 15.2 seconds with them, and all ten were caught both ways. The nightly run of that day judged 1604 mutants in 108 shards: 425 minutes of builds and 440 minutes of tests for the viable ones, 87 minutes for the unviable ones and 291 minutes for the baselines. The value is set on the steps and not on the job, because rust-cache puts every variable of the job whose name starts with `CARGO` into its key. The third-party crates of the restored cache are not compiled again: cargo builds them without incremental data either way. `target/` grows, from 2.3 GB to 4.1 GB in the measurement. The latency tests of the User service events stay first, although every mutant of `service` waits about 32 seconds for them. Run last, after the other 3191 tests, their burst took 0.5, 0.8 and 1.2 seconds at the 99th percentile, against 0.2 seconds when they run first and a test budget of 0.75 seconds. So they failed without a mutant in two of three runs, and a mutant that no test catches would have counted as caught.

Fallback when the changed code of a story still exceeds the budget:

- split the story, so that its changed code fits the matrix (120 × 15 mutants at up to about 90 seconds each);
- move further broker tests from the compose broker to the in-process `test-broker` of krafka;
- if that is not enough, stop and report to the owner.

A shard timeout is never raised above 45 minutes, no mutant or file is excluded and no test is deleted to make a run fit.

## Protected-change requests

Changes that need a protected file, each with its decision. A request is applied only after the owner approves it: the pull request carries the `approved-config-change` label and the session that edits the files runs with `ALLOW_PROTECTED_CONFIG_EDIT=1`.

| Request | Protected paths | Requested | Decision | Record |
| --- | --- | --- | --- | --- |
| Allow-list additions for the gateway | `architecture.toml` | 2026-11-21 | approved by the owner on 2026-11-21, applied by Story 2.3 | `docs/adr/0023-allow-list-additions-for-the-gateway.md` |
| Resize the mutation matrix to 16 shards of 60 mutants: `per_shard=60` and `max_shards=16` in `scripts/ci/mutation-plan.sh` (not protected itself), with the assertions of `tests/CLI/bats/ci_scripts.bats` updated in the same change (961 mutants give 16 shards, 120 give 2) | `tests/CLI/bats/ci_scripts.bats` | 2026-11-22 (Story 1.8) | not approved (2026-11-22); superseded by the next row | this section and [Mutation runtime budget](#mutation-runtime-budget) |
| Resize the mutation matrix to 20 shards of 30 mutants: `per_shard=30` and `max_shards=20` in `scripts/ci/mutation-plan.sh`, with the assertion of `tests/CLI/bats/ci_scripts.bats` updated in the same change (30 mutants give 1 shard, 31 give 2, 1300 give 20) | `tests/CLI/bats/ci_scripts.bats` | 2026-12-02 (issue #23, pull request 25) | approved by the owner on 2026-12-03 (`approved-config-change`), applied by issue #23; the suite budget becomes 30 seconds | this section and [Mutation runtime budget](#mutation-runtime-budget) |
| Raise the mutation matrix cap to 60 shards of 30 mutants: `max_shards=60` in `scripts/ci/mutation-plan.sh` (not protected itself), with the assertion of `tests/CLI/bats/ci_scripts.bats` updated in the same change (1300 mutants give 44 shards, 2000 give 60) | `tests/CLI/bats/ci_scripts.bats` | 2026-12-07 (issue #27, pull request 32) | approved by the owner (`approved-config-change` on pull request 32), applied by issue #27; the 1693 mutants of the diff overflow 20 shards of 45 minutes, and the shard size and timeout stay unchanged | this section and [Mutation runtime budget](#mutation-runtime-budget) |
| Resize the mutation matrix to 120 shards of 15 mutants: `per_shard=15` and `max_shards=120` in `scripts/ci/mutation-plan.sh` (not protected itself), with the assertion of `tests/CLI/bats/ci_scripts.bats` updated in the same change (15 mutants give 1 shard, 16 give 2, 1300 give 87, 2000 give 120) | `tests/CLI/bats/ci_scripts.bats` | 2026-12-07 (issue #27, pull request 32) | approved by the owner (`approved-config-change` on pull request 32), applied by issue #27; at 30 mutants of `service` (about 90 s each) two shards still ran into the 45-minute timeout, which stays unchanged | this section and [Mutation runtime budget](#mutation-runtime-budget) |
| Run the latency tests of the User service events (`user_events::latency::` of the `integration` binary of `service`) with no other test beside them: an override with `test-group = 'user-events-latency'` (a test group with `max-threads = 1`) and `threads-required = 'num-test-threads'` in the profiles `default`, `ci` and `mutants`; no other setting and no timeout changed | `.config/nextest.toml` | 2026-12-03 (issue #23, pull request 25) | approved by the owner on 2026-12-03 (`approved-config-change`), applied by issue #23 | this section and [Latency budget of a revocation event (NFR-19)](#latency-budget-of-a-revocation-event-nfr-19) |
| PC-1: remove the entries that exist only for the AWS SDK, refuse the AWS SDK crates, and drop LocalStack and the AWS load runner from the Makefile tests, the tool versions and the permission policy | `deny.toml`, `architecture.toml`, `make/tool-versions.mk`, `.claude/settings.json`, `tests/CLI/bats/` | 2026-12-24 (Kubernetes story 16.1) | approved by the owner on 2026-12-26, applied by pull request 76 | issue #44, pull request 71 |
| PC-6: accept a job without `timeout-minutes` when the job calls a reusable workflow, where GitHub refuses that key; every job of the called workflow sets it | `scripts/check-invariants.sh`, `tests/CLI/bats/` | 2026-12-24 (Kubernetes story 16.7) | approved by the owner on 2026-12-26, applied by pull request 76 | pull request 71 |
| PC-2: pin Helm, helm-unittest and Tilt with the other tools | `make/tool-versions.mk` | 2026-12-23 (Kubernetes stories 16.3 and 16.13) | open | [helm-chart.md](helm-chart.md#run-the-checks) |
| PC-3: leave the chart templates, which are no valid YAML before they are rendered, out of the formatters | `.prettierignore`, `.yamllint.yml` | 2026-12-23 (Kubernetes story 16.3) | open; needed only if a gate reads a template | this section |
| PC-4: run `check-additive-migrations`, `test-delivery-scripts` and `test-chart` as gates | `make/gates.mk`, `scripts/check-invariants.sh` | 2026-12-23 (Kubernetes stories 16.3, 16.8 and 16.14) | open; until then `chart-testing.yml` runs the first and the last on every pull request without being required, and its job `Service chart` runs `tests/delivery` too, not required either | [make-targets-service.md](make-targets-service.md) |
| PC-5: remove the checks of the EKS manifests together with these manifests | the Bats files `deploy-manifests` and `deploy-platform` | 2026-12-23 (Kubernetes story 16.3) | approved by the owner on 2026-12-27, applied by pull request 83 | [ADR 0035](adr/0035-one-zone-sizing-behind-the-shared-edge.md) |
| PC-7: let a job named `alert` hold `issues: write` in a workflow that no pull request starts | `scripts/check-invariants.sh`, `tests/CLI/bats/` | 2026-12-26 (Kubernetes story 16.18) | approved by the owner on 2026-12-26, applied by pull request 76 | issue #60 |
| PC-9: let the gates `mutation-tests-diff` and `bats` run in `scheduled.yml` instead of on every pull request, and read the Bats groups from there | `scripts/check-invariants.sh` | 2026-12-26 (bootstrap-infrastructure issue 950) | approved by the owner on 2026-12-26; applied in pull request 77 with the label `approved-config-change` | [ADR 0010](adr/0010-workflow-layout.md) |
| PC-8: accept the unfixed finding CVE-2026-146838 of the production image until 2027-01-22 | `.trivyignore` | 2026-12-26 | approved by the owner on 2026-12-26, applied by pull request 76 | [Accepted findings](#accepted-findings-trivyignore-and-gitleaksignore) |
| PC-10: let `service-diff.yml` and `service-rules.yml` be called without a timeout, and let only the pinned call of `service-diff.yml` write its comment | `scripts/check-invariants.sh`, `tests/CLI/bats/called_workflows.bats` | 2026-12-27 (issue 29) | approved by the owner on 2026-12-27, applied by pull request 83 | [Repository settings of the service](repository-settings-service.md) |
| PC-11: keep the formatter off `/deploy/chart/release.yaml`, which only the release robot writes | `.prettierignore` | 2026-12-28 (issue #29) | approved by the owner on 2026-12-28 for this one entry, applied by pull request 89 | [The first deploy](platform.md) |
| PC-12: accept two false alarms of the secret scan in commit `65cfb0b`, which read the address of Valkey (`…:26379/valkey`) as a key; the files no longer cause them, and only the history does | `.gitleaksignore` | 2026-12-28 (issue #29, pull request 88) | open: without it the check `Security policy` of pull request 88 stays red | [Accepted findings](#accepted-findings-trivyignore-and-gitleaksignore) |

## Accepted findings: `.trivyignore` and `.gitleaksignore`

A finding of a scanner is fixed, not accepted, unless no fix exists. An accepted finding is an entry with a date, a reason and a review date, so that nothing stays accepted without a decision.

`.trivyignore` lists vulnerability identifiers for the image scan (`make image-scan`, severities HIGH and CRITICAL). One identifier per line, with the comment lines directly above it:

```text
# 2026-11-10: libexample 1.2.3 in the runtime layer; no fixed package exists yet.
# The vulnerable function is not reachable from the service. Review by 2027-02-10.
CVE-2026-00000
```

The publishing workflow of the organisation scans again, for CRITICAL findings only, and does not read `.trivyignore`. To accept a CRITICAL finding there, add it to `.trivyignore.yaml` too, with `id`, `statement` and `expired_at`, at most 90 days ahead.

`.gitleaksignore` lists fingerprints of accepted secret-scan findings, one fingerprint per line, with a dated comment above it. Take the fingerprint from the finding that `make secrets-scan` prints (`<commit>:<file>:<rule>:<line>` for a history finding, `<file>:<rule>:<line>` for a working file):

```text
# 2026-11-10: documented example token in an example file, not a credential. Review by 2027-02-10.
config/example.txt:generic-api-key:42
```

Rules for both files:

1. Add an entry only in a pull request that states why the finding cannot be fixed. A real secret is never accepted: revoke and rotate it, then remove it from the history.
2. Every entry carries the date of acceptance, the reason and the review date. The review date is at most three months away.
3. When the review date has passed, either remove the entry (the finding is fixed) or renew it with a new date and reason.
4. Both files belong to the service after a repository is created from the template, and template sync ignores them.
