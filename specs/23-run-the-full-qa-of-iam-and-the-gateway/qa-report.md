# QA report 2: black-box E2E of IAM and the gateway on HEAD (issue #23)

Verdict: **PASS**. Checks: **642** (PASS 634, FAIL 0, OBS 8). QA run 1 on main had 617 checks (603 PASS, 7 FAIL, 7 OBS); the 7 FAIL rows (defects F1 to F4) are PASS here, the other rows kept their result, and 25 rows are new (22 Story 4.1 regression probes, 3 stored-legacy-route probes of which 2 PASS and 1 is OBS). OBS means behaviour the contract does not clearly define, reported for the owner to decide; it is not a FAIL.

Build: commit `df7cf13a16962af972efaff8cfc056072c426b4b` (branch `feat/23-run-the-full-qa-of-iam-and-the-gateway`, PR 25), production image built with `docker build --target prod` from `git archive HEAD` (a clean export of the commit, so concurrent uncommitted edits of the working tree are not in the image), image id `sha256:3dc9ac999f88` tagged `api-gateway-service-app:qa-head`. Date 2026-12-01.

## QA run 3 (final code, commit 70bbfec)

Verdict: **PASS**. The production image was built from a clean `git archive` of `70bbfec` (image `sha256:56f2d10c147b`, tagged `api-gateway-service-app:qa-final`; its environment holds `MIMALLOC_ARENA_EAGER_COMMIT=0` and `MIMALLOC_PURGE_DELAY=0`) and run on the same isolated stack. The later commits of the branch change only the Qlty configuration, a test and documentation. Every script of run 2 was re-run: the results equal those of run 2 row for row, and the one harness artefact of run 2 (the audit list read 0.3 s after a write) did not recur, so no row is FAIL. The Cucumber suite, the gateway end-to-end suite, Schemathesis, both smoke load jobs and `Tests and coverage` pass in the pull-request CI on the same code.

| Check | Result |
| --- | --- |
| Revocation, 40 sequential sessions, acknowledgement to 401 p99 | 1 ms (send to 401 p99 52 ms) |
| Revocation, 20 user cut-offs, acknowledgement to 401 p99 | 7 ms (send to 401 p99 55 ms) |
| Revocation, burst of 30, acknowledgement to 401 p99 | 6 ms (send to 401 p99 167 ms) |
| Revocation after 310 s of idle, 3 trials | 401 within 1 ms of the acknowledgement; 45 to 50 ms from the send |
| Database stopped for 20 s | proxied requests kept answering 200 from the gateway's snapshot; management writes answered 500 while the database was down |
| Database started again | the first revocation answered 201 and the first proxied request 200 after 0.24 s |
| Memory, idle (cgroup anon MiB) | app 12.4, iam-gateway 30.7, iam-gateway-local 31.0 |
| Memory, after 800 rps through the gateway | app 11.7, iam-gateway 30.6, iam-gateway-local 41.5 |
| Memory, after the iam-management average profile, then 120 s later | app 28.9, then 23.2; iam-gateway 38.6; iam-gateway-local 48.6 |

The memory figures are at the level of `main` (story 2.2 of #23, `docs/operations.md`, "Memory and the allocator"), and memory goes back after the load.

## Environment

- Compose project `api-gateway-service-load` (never the default project `api-gateway-service`, which was not touched): `app` (IAM control plane) on 127.0.0.1:18082, `iam-gateway` on 18083 (namespace `iam`, host `iam.qa.test` to iam-control), `iam-gateway-local` on 18084 (namespace `local`, host `gw.qa.test` to the plugin stub upstream), STREAM_IDLE_TIMEOUT=20s. Same overrides as run 1 (`qa.override.yml`: Sync-Fence static discovery for `app`, second gateway); `JWT_PUBLIC_KEYS_HOST_FILE` is the key that `mint.sh` signs with.
- Bootstrap: `service iam-bootstrap --admin-service qa-admin --iam-host iam.qa.test`. The admin is the service principal `qa-admin`. Only `mint.sh` test tokens (and tokens forged with the same test key for negative cases) were used; no token value is printed anywhere in this report.
- Scripts: the 15 scripts s1 to s12 of run 1 (REST, GraphQL, WebSocket, SSE, IAM management, gateway pipeline, faults, read-your-writes), re-run unchanged except the expectation of one row (see "Changed expectations"), plus s13 and s14 (Story 4.1 regression probes), plus the revocation rig (`rev.py`: sequential, burst, idle).
- Not testable on this stack (same as run 1): GraphQL over WebSocket after authentication (the stub upstream does not echo the subprotocol), the User service events consumer (`USER_EVENTS_TOPIC` unset), TLS, mesh and proxy-protocol listeners, Kubernetes discovery.
- Cucumber suite (`make e2e-tests`): **not run (deferred to PR CI)**. The target runs `ensure-deps` and `setup-test-db`, which use the default compose project and drop and recreate `app_test` in its database; it cannot target the isolated stack. CI runs the End-to-end tests job.

## Changed expectations (expected changes versus run 1)

| Row | Run 1 | HEAD | Result |
| --- | --- | --- | --- |
| F1 get role, upstream, route and bulk operation with a malformed id | 422 validation-failed | 400 application/problem+json "Invalid identifier" (also spec, policy, PATCH and DELETE variants) | PASS |
| F2 upstream namespace `iam` | contract said only kube-system and kube-public | docs now name `iam` as refused; 422 reserved on create is the documented answer; `kube-system` also 422; namespace `local` 201 | PASS (expectation changed from 201 to 422) |
| F3 route CORS `http://insecure.test` | 201 stored | 422 naming `cors` on create (single http origin, http mixed with https, https with a path) and on update; https origins still 201 and 200 | PASS |
| F3 stored legacy http route | not probed | a route with an http origin inserted directly into the QA database still reads 200 by id and in the list | PASS |
| F4 route flagged `graphql` without `bodyLimitBytes` | 1048576 | 65536; an explicit 2048 is kept; a plain route still gets 1048576 | PASS |

## FAIL table

No FAIL rows. Nothing to reproduce. The reproductions of run 1 (F1 to F4) now give the expected answers:

```bash
TOKEN=<test token for a holder of iam-platform-admin>   # from mint.sh, not printed
IAM=http://localhost:18082
curl -si -H "Authorization: Bearer $TOKEN" $IAM/api/roles/not-a-uuid            # 400 problem+json
curl -si -H "Authorization: Bearer $TOKEN" $IAM/api/upstreams/xyz               # 400
curl -si -H "Authorization: Bearer $TOKEN" $IAM/api/routes/zzz                  # 400
curl -si -H "Authorization: Bearer $TOKEN" $IAM/api/bulk-operations/xyz         # 400
curl -si -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' $IAM/api/upstreams -d '{"name":"qa-ns-iam","namespace":"iam","service":"s","catalogService":"qa","port":8080,"protocol":"http1"}'   # 422 reserved (documented)
curl -si -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' $IAM/api/routes -d '{"host":"gw.qa.test","methods":["GET"],"pathPattern":"/cors-http","service":"qa","upstreamId":"<id of an upstream whose catalogService is qa>","cors":{"origins":["http://insecure.test"],"methods":["GET"],"headers":[],"allowCredentials":false,"maxAgeSeconds":60}}'   # 422 naming cors
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' $IAM/api/routes -d '{"host":"gw.qa.test","methods":["POST"],"pathPattern":"/graphql","service":"qa","upstreamId":"<id>","graphql":true}' | jq .bodyLimitBytes   # 65536
```

## Revocation latency (NFR-19 target: p99 at most 1 s from acknowledgement to enforcement)

Method as in run 1: a ROLE_USER token for a fresh user holding `qa-reader`; wait until `GET /v1/items` through the gateway on 18084 is 200; `POST /api/session-revocations`; poll the gateway every 2 ms until the first 401. "ack to 401" is the time from the HTTP response of the revocation to the first 401; "send to 401" includes the revocation request, which waits for Sync-Fence.

| scenario | n | ack to 401 p50 / p95 / p99 / max (ms) | send to 401 p50 / p95 / p99 / max (ms) | never 401 |
| --- | --- | --- | --- | --- |
| sequential, `sessionIds` | 40 | 0.7 / 1 / 1 / 1 | 42 / 45 / 46 / 46 | 0 |
| sequential, user cut-off (no `sessionIds`) | 20 | 1 / 2 / 3 / 3 | 48 / 60 / 62 / 62 | 0 |
| burst, 30 concurrent revocations | 30 | 2 / 7 / 7 / 7 | 129 / 148 / 149 / 149 | 0 |
| after 310 s fully idle gateway (3 trials, one per idle period) | 3 | 1.2, 1.0, 1.1 (individual values) | 53, 49, 51 (individual values) | 0 |

All writes answered 201 and enforcement followed in every trial (93 of 93). Read-your-writes also held: 15 of 15 "revoke assignment, then immediate gateway request" pairs returned 403 (0 stale allows). Compared with run 1 the sequential send to 401 fell from about 50 ms to about 42 ms and the 30-way burst from about 525 ms to 149 ms (the serialised writes got faster); every value is far below the 1 s target.

## Evidence summary

- 642 rows from the scripted runs s1 to s14 (s10b and s10c are not aggregated, as in run 1; s8b is the re-read of the audit rows). Counts by outcome: 634 PASS, 8 OBS, 0 FAIL.
- The harness re-run rows carry the same notes as in run 1. One row of this run needed a note: "last_administrator rejection audited (scan newest 100 events)" ran 0.3 s after the rejections and the audit list lags a write by up to about 1 s, so it read before the records appeared; on re-read both records exist (`user_role.revoke` and `user_role.update`, outcome rejected, reason `last_administrator`), classified PASS with that note.
- Logs of every container of the stack (35,427 lines): 0 ERROR lines, 0 panics, no credential-like string (`eyJ`, `Bearer `, `Authorization`, `cookie` all 0). WARN lines: `KAFKA_CONFIG_GATES is relaxed` (steady, compose only), one rate-limit-store degraded line while Valkey was stopped by the fault check, one Sync-Fence "state topic ahead" line at startup.
- The default compose project and its containers were not touched.

## Observations (contract silent or ambiguous, not counted as FAIL)

- O1 `POST /api/session-revocations` without `sessionIds` (cut-off) answers 201 with an id that `GET /api/session-revocations/{id}` returns 404 for, and the list omits cut-offs; the cut-off is readable only at `GET /api/users/{id}/token-cutoff`.
- O2 Role names of whitespace only are accepted (FR-20 forbids only control characters).
- O3 Route pattern `/a/../b` is accepted at creation but can never match (the gateway rejects dot segments with 400).
- O4 Spec upload `{"openapi":"3.1.0"}` (no `info`, no `paths`) is accepted as a draft with 0 operations.
- O5 `Sec-WebSocket-Version: 8` upgrade through a streaming route gives 101, not 426.
- O6 A 9 KB bearer token is accepted by IAM; iam-control accepts a 70 KB header (the gateway answers 431 from 20 KB).
- O7 `If-Match: *` returns 412 (RFC 9110 would treat it as matching any current representation); weak and unquoted forms also 412.
- O13 (new) PATCH of an unrelated field (`bodyLimitBytes`) on a legacy stored route that has an http CORS origin answers 422 on `cors.origins`: the whole record is re-validated, so the origin has to be fixed first. Such a route cannot be created through the API any more; it can exist only from data written before Story 4.1.

Run 1 observations O8 to O12 keep their numbers (serde wording in query errors, KAFKA_CONFIG_GATES log noise, GraphQL 403 problem type names, compose default `POD_NAMESPACE=local`, no credential in logs) and were seen unchanged; they are not table rows. O1 to O6 give the 7 OBS rows of run 1 (O6 has two rows, O7 has none) and O13 is the eighth.

## Evidence table

Each row is one scripted check. `OBS` rows carry their note.

| # | check | method | URL | expected | result |
|---|---|---|---|---|---|
| 1 | no token roles | GET | /api/roles | 401 problem+json, WWW-Authenticate Bearer | PASS |
| 2 | garbage token | GET | /api/roles | 401 | PASS |
| 3 | no-grant token roles | GET | /api/roles | 403 problem | PASS |
| 4 | admin list roles | GET | /api/roles | 200 items | PASS |
| 5 | create role | POST | /api/roles | 201 + Location + ETag | PASS |
| 6 | idempotent replay create role | POST | /api/roles | same id replay | PASS |
| 7 | idempotency key reuse other body | POST | /api/roles | 422 | PASS |
| 8 | duplicate role name | POST | /api/roles | 409 | PASS |
| 9 | duplicate role name case-insens | POST | /api/roles | 409 (listing is case-insens.) | PASS |
| 10 | create role empty body obj | POST | /api/roles | 422/400 | PASS |
| 11 | create role empty name | POST | /api/roles | 422 | PASS |
| 12 | create role name 101 | POST | /api/roles | 422 | PASS |
| 13 | create role desc 1001 | POST | /api/roles | 422 | PASS |
| 14 | create role unknown field | POST | /api/roles | 400/422 naming field | PASS |
| 15 | malformed json | POST | /api/roles | 400 | PASS |
| 16 | wrong content type | POST | /api/roles | 415 | PASS |
| 17 | missing content type | POST | /api/roles | 415 | PASS |
| 18 | unicode role name | POST | /api/roles | 201 round-trip | PASS |
| 19 | NUL in role name | POST | /api/roles | 400/422 | PASS |
| 20 | huge body 2MB | POST | /api/roles | 413 | PASS |
| 21 | get role | GET | /api/roles/{id} | 200 + ETag | PASS |
| 22 | get unknown role | GET | /api/roles/{unknown} | 404 problem | PASS |
| 23 | get role bad id | GET | /api/roles/not-a-uuid | 400 | PASS |
| 24 | patch no If-Match | PATCH | /api/roles/{id} | 428 | PASS |
| 25 | patch stale If-Match | PATCH | /api/roles/{id} | 412 | PASS |
| 26 | patch malformed If-Match | PATCH | /api/roles/{id} | 400/412/428 | PASS |
| 27 | patch ok | PATCH | /api/roles/{id} | 200 new ETag | PASS |
| 28 | patch nulls | PATCH | /api/roles/{id} | 200 (no-op) or 422 | PASS |
| 29 | patch rename to existing | PATCH | /api/roles/{id} | 409 | PASS |
| 30 | patch system role | PATCH | /api/roles/{sys} | 403 (openapi) / 409 system_entry (docs) | PASS |
| 31 | delete system role | DELETE | /api/roles/{sys} | 403 | PASS |
| 32 | roles limit=1 | GET | /api/roles?limit=1 | 200 1 item + nextCursor | PASS |
| 33 | roles page2 | GET | /api/roles?after= | 200 different item | PASS |
| 34 | roles query limit=0 | GET | /api/roles?limit=0 | 400/422 | PASS |
| 35 | roles query limit=101 | GET | /api/roles?limit=101 | 400/422 | PASS |
| 36 | roles query limit=-1 | GET | /api/roles?limit=-1 | 400/422 | PASS |
| 37 | roles query limit=abc | GET | /api/roles?limit=abc | 400/422 | PASS |
| 38 | roles query limit=100 | GET | /api/roles?limit=100 | 200 | PASS |
| 39 | roles query after=%%% | GET | /api/roles?after=%%% | 400/422 | PASS |
| 40 | roles query after=zzzz | GET | /api/roles?after=zzzz | 400/422 | PASS |
| 41 | roles query kind=bogus | GET | /api/roles?kind=bogus | 400/422 | PASS |
| 42 | roles query kind=custom | GET | /api/roles?kind=custom | 200 | PASS |
| 43 | roles query namePrefix=QA- | GET | /api/roles?namePrefix=QA- | 200 | PASS |
| 44 | roles query namePrefix=%F0%9F%9A%80 | GET | /api/roles?namePrefix=%F0%9F%9A%80 | 200 | PASS |
| 45 | roles query bogus=1 | GET | /api/roles?bogus=1 | 400/422 | PASS |
| 46 | roles PUT 405 | PUT | /api/roles | 405 + Allow | PASS |
| 47 | roles DELETE collection 405 | DELETE | /api/roles | 405 | PASS |
| 48 | role POST on item 405 | POST | /api/roles/{id} | 405 | PASS |
| 49 | roles HEAD | HEAD | /api/roles | 200 or 405 | PASS |
| 50 | roles OPTIONS | OPTIONS | /api/roles | 204/200/405 | PASS |
| 51 | unknown path | GET | /api/nonexistent | 404 problem | PASS |
| 52 | role perms get | GET | /api/roles/{id}/permissions | 200 | PASS |
| 53 | role perms put no If-Match | PUT | /api/roles/{id}/permissions | 428 | PASS |
| 54 | role perms put unknown key | PUT | /api/roles/{id}/permissions | 422 | PASS |
| 55 | role perms put reserved key | PUT | /api/roles/{id}/permissions | 200/202 | PASS |
| 56 | delete role | DELETE | /api/roles/{id} | 200 revokedAssignments | PASS |
| 57 | get deleted role | GET | /api/roles/{id} | 404 | PASS |
| 58 | delete deleted role | DELETE | /api/roles/{id} | 404 | PASS |
| 59 | create upstream | POST | /api/upstreams | 201 | PASS |
| 60 | duplicate upstream name | POST | /api/upstreams | 409 | PASS |
| 61 | upstream invalid: port 0 | POST | /api/upstreams | 400/422 | PASS |
| 62 | upstream invalid: port 65536 | POST | /api/upstreams | 400/422 | PASS |
| 63 | upstream invalid: bad protocol | POST | /api/upstreams | 400/422 | PASS |
| 64 | upstream invalid: empty name | POST | /api/upstreams | 400/422 | PASS |
| 65 | upstream invalid: uppercase name | POST | /api/upstreams | 400/422 | PASS |
| 66 | upstream invalid: namespace kube-system | POST | /api/upstreams | 400/422 | PASS |
| 67 | upstream invalid: retryBudget 101 | POST | /api/upstreams | 400/422 | PASS |
| 68 | upstream invalid: negative timeout | POST | /api/upstreams | 400/422 | PASS |
| 69 | upstream invalid: string port | POST | /api/upstreams | 400/422 | PASS |
| 70 | upstream invalid: unknown field | POST | /api/upstreams | 400/422 | PASS |
| 71 | upstream forwardCredentials by admin | POST | /api/upstreams | 201 (admin holds iam:upstream:credentials) | PASS |
| 72 | upstream namespace iam (docs now name IAM own namespace as refused) | POST | /api/upstreams | 422 reserved per updated docs/environment.md | PASS |
| 73 | create upstream no grant | POST | /api/upstreams | 403 | PASS |
| 74 | upstream of service iam | POST | /api/upstreams | 409 per spec | PASS |
| 75 | get upstream | GET | /api/upstreams/{id} | 200 ETag | PASS |
| 76 | get unknown upstream | GET | /api/upstreams/{id} | 404 | PASS |
| 77 | get upstream bad id | GET | /api/upstreams/xyz | 400 per openapi | PASS |
| 78 | patch upstream no If-Match | PATCH | /api/upstreams/{id} | 428 | PASS |
| 79 | patch upstream stale | PATCH | /api/upstreams/{id} | 412 | PASS |
| 80 | patch upstream ok | PATCH | /api/upstreams/{id} | 200 | PASS |
| 81 | patch system upstream | PATCH | /api/upstreams/{sys} | 409 system_entry | PASS - 409 /problems/system-entry as documented in operations.md |
| 82 | delete system upstream | DELETE | /api/upstreams/{sys} | 409 system_entry | PASS - 409 /problems/system-entry as documented |
| 83 | delete upstream | DELETE | /api/upstreams/{id} | 204/202 | PASS |
| 84 | upstreams limit=0 | GET | /api/upstreams?limit=0 | 400/422 | PASS |
| 85 | upload openapi spec | POST | /api/openapi-specs | 201 draft | PASS |
| 86 | re-upload identical spec | POST | /api/openapi-specs | 200 (idempotent) | PASS |
| 87 | upload malformed spec | POST | /api/openapi-specs | 422 | PASS |
| 88 | upload spec without info/paths | POST | /api/openapi-specs | 422 | OBS - {"openapi":"3.1.0"} accepted as a draft with 0 operations; contract silent |
| 89 | upload spec for service iam | POST | /api/openapi-specs | 403/409/422 | PASS |
| 90 | upload spec bad service name | POST | /api/openapi-specs | 422 | PASS |
| 91 | openapi spec 7MiB body | POST | /api/openapi-specs | 413 | PASS |
| 92 | get spec no document | GET | /api/openapi-specs/{id} | 200 no document | PASS |
| 93 | get spec includeDocument | GET | /api/openapi-specs/{id}?includeDocument=true | 200 with document | PASS |
| 94 | includeDocument invalid | GET | ...?includeDocument=maybe | 400/422 | PASS |
| 95 | spec diff | GET | /api/openapi-specs/{id}/diff | 200 | PASS |
| 96 | get unknown spec | GET | /api/openapi-specs/{unknown} | 404 | PASS |
| 97 | activate unknown spec | POST | /api/openapi-specs/{unknown}/permissions | 404 | PASS |
| 98 | activate spec unknown field | POST | /api/openapi-specs/{id}/permissions | 400/422 | PASS |
| 99 | activate spec | POST | /api/openapi-specs/{id}/permissions | 201/200 | PASS |
| 100 | activate spec again (no-op) | POST | /api/openapi-specs/{id}/permissions | 200 | PASS |
| 101 | list specs filter | GET | /api/openapi-specs?service=qa&status=active | 200 1 | PASS |
| 102 | list specs bad status | GET | /api/openapi-specs?status=bogus | 400/422 | PASS |
| 103 | rest-permissions service=qa | GET | /api/rest-permissions?service=qa | 200 6 keys | PASS |
| 104 | get rest-permission | GET | /api/rest-permissions/{id} | 200 | PASS |
| 105 | get unknown rest-permission | GET | /api/rest-permissions/{unknown} | 404 | PASS |
| 106 | rest-permissions method=GET | GET | /api/rest-permissions?method=GET | 200 | PASS |
| 107 | rest-permissions method=BOGUS | GET | /api/rest-permissions?method=BOGUS | 400/422 | PASS |
| 108 | rest-permissions active=true | GET | /api/rest-permissions?active=true | 200 | PASS |
| 109 | rest-permissions active=x | GET | /api/rest-permissions?active=x | 400/422 | PASS |
| 110 | rest-permissions sensitive=true | GET | /api/rest-permissions?sensitive=true | 200 | PASS |
| 111 | rest-permissions templatePrefix=/v1 | GET | /api/rest-permissions?templatePrefix=/v1 | 200 | PASS |
| 112 | rest-permissions limit=101 | GET | /api/rest-permissions?limit=101 | 400/422 | PASS |
| 113 | upload graphql spec | POST | /api/graphql-specs | 201 | PASS |
| 114 | upload invalid sdl | POST | /api/graphql-specs | 422 | PASS |
| 115 | activate graphql spec | POST | /api/graphql-specs/{id}/permissions | 200/201 | PASS |
| 116 | get gql spec includeSdl | GET | /api/graphql-specs/{id}?includeSdl=true | 200 sdl | PASS |
| 117 | gql spec diff | GET | /api/graphql-specs/{id}/diff | 200 | PASS |
| 118 | graphql-permissions service=qa | GET | /api/graphql-permissions?service=qa | 200 | PASS |
| 119 | get graphql-permission | GET | /api/graphql-permissions/{id} | 200 | PASS |
| 120 | get unknown graphql-permission | GET | /api/graphql-permissions/{unknown} | 404 | PASS |
| 121 | list gql specs | GET | /api/graphql-specs?service=qa | 200 | PASS |
| 122 | upload spec v2 | POST | /api/openapi-specs | 201 | PASS |
| 123 | spec v2 diff | GET | /api/openapi-specs/{id}/diff | 200 added /v1/new | PASS |
| 124 | retire draft spec | POST | /api/openapi-specs/{id}/retirement | 200/409 | PASS |
| 125 | create rate policy | POST | /api/rate-policies | 201 | PASS |
| 126 | dup rate policy name | POST | /api/rate-policies | 409 | PASS |
| 127 | rate policy invalid: limit 0 | POST | /api/rate-policies | 422/400 | PASS |
| 128 | rate policy invalid: periodMs 999 | POST | /api/rate-policies | 422/400 | PASS |
| 129 | rate policy invalid: periodMs 1500 | POST | /api/rate-policies | 422/400 | PASS |
| 130 | rate policy invalid: key bogus | POST | /api/rate-policies | 422/400 | PASS |
| 131 | rate policy invalid: fallback bogus | POST | /api/rate-policies | 422/400 | PASS |
| 132 | rate policy invalid: burst -1 | POST | /api/rate-policies | 422/400 | PASS |
| 133 | rate policy invalid: name 101 | POST | /api/rate-policies | 422/400 | PASS |
| 134 | rate policy invalid: limit string | POST | /api/rate-policies | 422/400 | PASS |
| 135 | get rate policy | GET | /api/rate-policies/{id} | 200 ETag | PASS |
| 136 | patch rate policy no If-Match | PATCH | /api/rate-policies/{id} | 428 | PASS |
| 137 | patch rate policy stale | PATCH | /api/rate-policies/{id} | 412 | PASS |
| 138 | patch rate policy | PATCH | /api/rate-policies/{id} | 200 limit 5 | PASS |
| 139 | get unknown rate policy | GET | /api/rate-policies/{unknown} | 404 | PASS |
| 140 | create route | POST | /api/routes | 201 | PASS |
| 141 | overlapping route | POST | /api/routes | 409 | PASS |
| 142 | route param pattern not overlapping literal | POST | /api/routes | 201 | PASS |
| 143 | route invalid: no methods | POST | /api/routes | 422/400 | PASS |
| 144 | route invalid: bad method | POST | /api/routes | 422/400 | PASS |
| 145 | route invalid: path without slash | POST | /api/routes | 422/400 | PASS |
| 146 | route invalid: path dotdot | POST | /api/routes | 422/400 | OBS - pattern /a/../b accepted; can never match because the gateway rejects dot segments (400) before routing |
| 147 | route invalid: path 2049 | POST | /api/routes | 422/400 | PASS |
| 148 | route invalid: host uppercase/space | POST | /api/routes | 422/400 | PASS |
| 149 | route invalid: unknown upstream | POST | /api/routes | 422/404/409 | PASS |
| 150 | route invalid: service != catalogService | POST | /api/routes | 409/422 | PASS |
| 151 | route invalid: service iam | POST | /api/routes | 409/422/403 | PASS |
| 152 | route invalid: bodyLimit 0 | POST | /api/routes | 422/400 | PASS |
| 153 | route invalid: retryPolicy bogus | POST | /api/routes | 422/400 | PASS |
| 154 | route invalid: unknown ratePolicy | POST | /api/routes | 422/404/409 | PASS |
| 155 | route invalid: 11 rate policies | POST | /api/routes | 422/400 | PASS |
| 156 | route invalid: enforcement bogus | POST | /api/routes | 422/400 | PASS |
| 157 | route invalid: cors bad origin | POST | /api/routes | 422/400 | PASS |
| 158 | route invalid: unknown field | POST | /api/routes | 422/400 | PASS |
| 159 | route invalid: upstreamId not uuid | POST | /api/routes | 422/400 | PASS |
| 160 | create route no grant | POST | /api/routes | 403 | PASS |
| 161 | anonymous route by admin | POST | /api/routes | 201 (admin holds iam:route:anonymous) | PASS |
| 162 | create anonymous /public/status | POST | /api/routes | 201 | PASS |
| 163 | create rate-limited route | POST | /api/routes | 201 | PASS |
| 164 | create CORS route | POST | /api/routes | 201 | PASS |
| 165 | create ws route | POST | /api/routes | 201 | PASS |
| 166 | create sse route | POST | /api/routes | 201 | PASS |
| 167 | get route | GET | /api/routes/{id} | 200 ETag | PASS |
| 168 | get unknown route | GET | /api/routes/{unknown} | 404 | PASS |
| 169 | get route bad id | GET | /api/routes/zzz | 400 per openapi | PASS |
| 170 | patch route no If-Match | PATCH | /api/routes/{id} | 428 | PASS |
| 171 | patch route stale | PATCH | /api/routes/{id} | 412 | PASS |
| 172 | patch route | PATCH | /api/routes/{id} | 200 | PASS |
| 173 | patch route empty methods | PATCH | /api/routes/{id} | 422 | PASS |
| 174 | patch route host 254 | PATCH | /api/routes/{id} | 422 | PASS |
| 175 | patch system route | PATCH | /api/routes/{sys} | 409 | PASS |
| 176 | delete system route | DELETE | /api/routes/{sys} | 409 | PASS |
| 177 | delete route no If-Match | DELETE | /api/routes/{id} | 428 | PASS |
| 178 | delete route stale | DELETE | /api/routes/{id} | 412 | PASS |
| 179 | delete route | DELETE | /api/routes/{id} | 204/202 | PASS |
| 180 | get deleted route | GET | /api/routes/{id} | 404 | PASS |
| 181 | routes query host=gw.qa.test | GET | /api/routes?host=gw.qa.test | 200 | PASS |
| 182 | routes query service=qa | GET | /api/routes?service=qa | 200 | PASS |
| 183 | routes query upstream=01a232f9-af1e-73d2-aa | GET | /api/routes?upstream=01a232f9-af1e-73d2-aa | 200 | PASS |
| 184 | routes query limit=0 | GET | /api/routes?limit=0 | 400/422 | PASS |
| 185 | routes query limit=101 | GET | /api/routes?limit=101 | 400/422 | PASS |
| 186 | routes query limit=1 | GET | /api/routes?limit=1 | 200 | PASS |
| 187 | routes query bogus=1 | GET | /api/routes?bogus=1 | 400/422 | PASS |
| 188 | routes query upstream=notuuid | GET | /api/routes?upstream=notuuid | 400/422 | PASS |
| 189 | routes query host=hhhhhhhhhhhhhhhhhhhhhhhhh | GET | /api/routes?host=hhhhhhhhhhhhhhhhhhhhhhhhh | 200/400/422 | PASS |
| 190 | get route configuration | GET | /api/route-configurations/{host} | 200 ETag | PASS |
| 191 | route configuration of empty host | GET | /api/route-configurations/{host} | 200 empty | PASS |
| 192 | put route configuration no If-Match | PUT | /api/route-configurations/{host} | 428 | PASS |
| 193 | put route configuration stale | PUT | /api/route-configurations/{host} | 412 | PASS |
| 194 | dry run removing a route | PUT | ...?dryRun=true | 200 diff removed=1, nothing written | PASS |
| 195 | dry run wrote nothing | GET | /api/routes?host= | same route count | PASS |
| 196 | put empty set deletes all (then restore) | PUT | /api/route-configurations/{host} | 200/202 | PASS |
| 197 | routes gone after empty put | GET | /api/routes?host= | 0 | PASS |
| 198 | restore route set | PUT | /api/route-configurations/{host} | 200/202 | PASS |
| 199 | put duplicate routes in set | PUT | /api/route-configurations/{host} | 409/422 | PASS |
| 200 | put routes wrong type | PUT | /api/route-configurations/{host} | 400/422 | PASS |
| 201 | put empty set on iam host (system routes) | PUT | /api/route-configurations/iam.qa.test | 409/403/422 | PASS |
| 202 | put route configuration no grant | PUT | /api/route-configurations/{host} | 403 | PASS |
| 203 | create qa-reader role | POST | /api/roles | 201 | PASS |
| 204 | grant wildcard w/ admin | PUT | /api/roles/{id}/permissions | 200/202 | PASS |
| 205 | role perms after wildcard | GET | /api/roles/{id}/permissions | wildcard=true entries | PASS |
| 206 | assign role to qa-reader | POST | /api/user-roles | 201 | PASS |
| 207 | assign role to qa-limited | POST | /api/user-roles | 201 | PASS |
| 208 | duplicate assignment | POST | /api/user-roles | 409 | PASS |
| 209 | assign to self (FR-25) | POST | /api/user-roles | 403 | PASS |
| 210 | assign unknown role | POST | /api/user-roles | 404/422 | PASS |
| 211 | assign bad subject kind | POST | /api/user-roles | 422 | PASS |
| 212 | assign empty subject id | POST | /api/user-roles | 422 | PASS |
| 213 | assign subject id 256 | POST | /api/user-roles | 422 | PASS |
| 214 | assign project scope w/o projectId | POST | /api/user-roles | 422 | PASS |
| 215 | assign with past expiry | POST | /api/user-roles | 422 | PASS |
| 216 | assign with bad expiry | POST | /api/user-roles | 422/400 | PASS |
| 217 | assign no grant | POST | /api/user-roles | 403 | PASS |
| 218 | get user-role | GET | /api/user-roles/{id} | 200 ETag | PASS |
| 219 | get unknown user-role | GET | /api/user-roles/{unknown} | 404 | PASS |
| 220 | patch user-role no If-Match | PATCH | /api/user-roles/{id} | 428 | PASS |
| 221 | patch user-role stale | PATCH | /api/user-roles/{id} | 412 | PASS |
| 222 | patch user-role expiry | PATCH | /api/user-roles/{id} | 200 | PASS |
| 223 | patch user-role empty body | PATCH | /api/user-roles/{id} | 422/400 | PASS |
| 224 | user-roles query subjectKind=service | GET | /api/user-roles?subjectKind=service | 200 | PASS |
| 225 | user-roles query subjectKind=robot | GET | /api/user-roles?subjectKind=robot | 400/422 | PASS |
| 226 | user-roles query subjectId=qa-reader | GET | /api/user-roles?subjectId=qa-reader | 200 | PASS |
| 227 | user-roles query roleId=01a232f9-b864-73b4-9516 | GET | /api/user-roles?roleId=01a232f9-b864-73b4-9516 | 200 | PASS |
| 228 | user-roles query roleId=zz | GET | /api/user-roles?roleId=zz | 400/422 | PASS |
| 229 | user-roles query includeExpired=true | GET | /api/user-roles?includeExpired=true | 200 | PASS |
| 230 | user-roles query includeExpired=maybe | GET | /api/user-roles?includeExpired=maybe | 400/422 | PASS |
| 231 | user-roles query limit=0 | GET | /api/user-roles?limit=0 | 400/422 | PASS |
| 232 | user-roles query projectId=54a9efa5-4066-4dc3-9 | GET | /api/user-roles?projectId=54a9efa5-4066-4dc3-9 | 200 | PASS |
| 233 | role-permissions of qa-reader (non-uuid id) | GET | /api/users/{userId}/role-permissions | 200 or 400/422 | PASS |
| 234 | role-permissions unknown user | GET | /api/users/{uuid}/role-permissions | 200 empty | PASS |
| 235 | role-permissions bad projectId | GET | ... | 400/422 | PASS |
| 236 | anonymous route broader than protected | POST | /api/routes | 409 | PASS |
| 237 | /users/{id} next to /users/{name} | POST | /api/routes | 409 route_table_conflict | PASS |
| 238 | audit-only route by admin | POST | /api/routes | 201 | PASS |
| 239 | cors http origin | POST | /api/routes | 422 (exact https origins) | PASS |
| 240 | cors maxAge 86401 | POST | /api/routes | 422 | PASS |
| 241 | validate allow | POST | /api/access-validations | 200 allow | PASS |
| 242 | validate caller without iam:validate:* | POST | /api/access-validations | 403 | PASS |
| 243 | validate unknown op | POST | /api/access-validations | 200 deny unknown_operation | PASS |
| 244 | validate no-grant subject | POST | /api/access-validations | 200 deny permission_missing | PASS |
| 245 | validate junk credential | POST | /api/access-validations | 200 deny token_invalid | PASS |
| 246 | validate unknown service | POST | /api/access-validations | 200 deny unknown_service | PASS |
| 247 | validate minPolicyVersion too high | POST | /api/access-validations | 422 | PASS |
| 248 | validate credential 8193 | POST | /api/access-validations | 422/400 | PASS |
| 249 | validate empty requestId | POST | /api/access-validations | 422 | PASS |
| 250 | validate 101 permissions | POST | /api/access-validations | 422 | PASS |
| 251 | validate missing credential | POST | /api/access-validations | 422/400 | PASS |
| 252 | validate by permission keys | POST | /api/access-validations | 200 allow | PASS |
| 253 | validate graphql doc | POST | /api/access-validations | 200 allow | PASS |
| 254 | validate graphql unknown field | POST | /api/access-validations | 200 deny unknown_operation | PASS |
| 255 | validate graphql malformed | POST | /api/access-validations | 200 deny malformed_operation | PASS |
| 256 | validate both rest and graphql | POST | /api/access-validations | 200 deny malformed_operation or 422 | PASS |
| 257 | batch of 3 | POST | /api/access-validations/batch | 200 3 decisions in order | PASS - response key is "results" per AccessValidationBatch schema; 3 decisions in order |
| 258 | batch empty | POST | /api/access-validations/batch | 422 | PASS |
| 259 | batch 101 | POST | /api/access-validations/batch | 422 | PASS |
| 260 | batch 100 | POST | /api/access-validations/batch | 200 | PASS |
| 261 | batch with malformed item | POST | /api/access-validations/batch | 200 or 422 | PASS |
| 262 | resolve token | POST | /api/token-resolutions | 200 valid subject | PASS |
| 263 | resolve junk token | POST | /api/token-resolutions | 200 invalid | PASS |
| 264 | resolve token no grant | POST | /api/token-resolutions | 403 | PASS |
| 265 | resolve token empty | POST | /api/token-resolutions | 422/400 | PASS |
| 266 | token: alg none | GET | /api/roles?limit=1 | 401 | PASS |
| 267 | token: HS256 with public key as secret | GET | /api/roles?limit=1 | 401 | PASS |
| 268 | token: tampered payload | GET | /api/roles?limit=1 | 401 | PASS |
| 269 | token: expired | GET | /api/roles?limit=1 | 401 | PASS |
| 270 | token: nbf in future | GET | /api/roles?limit=1 | 401 | PASS |
| 271 | token: wrong issuer | GET | /api/roles?limit=1 | 401 | PASS |
| 272 | token: wrong audience | GET | /api/roles?limit=1 | 401 | PASS |
| 273 | token: service token w/o iam audience | GET | /api/roles?limit=1 | 401 | PASS |
| 274 | token: service token lifetime 1000s | GET | /api/roles?limit=1 | 401 | PASS |
| 275 | token: no exp | GET | /api/roles?limit=1 | 401 | PASS |
| 276 | token: no sub | GET | /api/roles?limit=1 | 401 | PASS |
| 277 | token: alg RS256 + unknown kid | GET | /api/roles?limit=1 | 401/200 | PASS |
| 278 | token: oversized token 9KB | GET | /api/roles?limit=1 | 401 | OBS - 9 KB bearer accepted; decision API caps credential at 8192 but bearer has no documented cap |
| 279 | token: valid control | GET | /api/roles?limit=1 | 200 | PASS |
| 280 | Basic scheme | GET | /api/roles | 401 | PASS |
| 281 | lowercase bearer scheme | GET | /api/roles | 200 (scheme case-insensitive, RFC 9110) | PASS |
| 282 | double space after Bearer | GET | /api/roles | 401/200 | PASS |
| 283 | cookie token on IAM API (FR-3) | GET | /api/roles | 200 per FR-3 | PASS |
| 284 | user token without grants on IAM | GET | /api/roles | 403 | PASS |
| 285 | revoke sessions no grant | POST | /api/session-revocations | 403 | PASS |
| 286 | revoke sessions | POST | /api/session-revocations | 201 | PASS |
| 287 | revoke bad userId | POST | /api/session-revocations | 422 | PASS |
| 288 | revoke empty body | POST | /api/session-revocations | 422 | PASS |
| 289 | revoke empty session id | POST | /api/session-revocations | 422 | PASS |
| 290 | get revocation | GET | /api/session-revocations/{id} | 200 | PASS |
| 291 | get unknown revocation | GET | /api/session-revocations/{unknown} | 404 | PASS |
| 292 | session-revocations userId=0222e3eb-6c9a-431b-978d-f2b1dde00648 | GET | /api/session-revocations?userId=0222e3eb-6c9a-431b-978d-f2b1dde00648 | 200 | PASS |
| 293 | session-revocations userId=bad | GET | /api/session-revocations?userId=bad | 400/422 | PASS |
| 294 | session-revocations source=bogus | GET | /api/session-revocations?source=bogus | 400/422 | PASS |
| 295 | session-revocations from=2026-01-01T00:00:00Z | GET | /api/session-revocations?from=2026-01-01T00:00:00Z | 200 | PASS |
| 296 | session-revocations from=bad | GET | /api/session-revocations?from=bad | 400/422 | PASS |
| 297 | session-revocations limit=0 | GET | /api/session-revocations?limit=0 | 400/422 | PASS |
| 298 | token cutoff of revoked user | GET | /api/users/{id}/token-cutoff | 200 or 404 | PASS |
| 299 | token cutoff unknown user | GET | /api/users/{id}/token-cutoff | 404 | PASS |
| 300 | global cutoff no grant | POST | /api/global-token-cutoffs | 403 | PASS |
| 301 | global cutoff current (unset) | GET | /api/global-token-cutoffs/current | 404 | PASS |
| 302 | policy-status no grant | GET | /api/policy-status | 403 | PASS |
| 303 | resync no grant | POST | /api/policy-resyncs | 403 | PASS |
| 304 | resync no reason | POST | /api/policy-resyncs | 422 | PASS |
| 305 | resync reason 501 | POST | /api/policy-resyncs | 422 | PASS |
| 306 | resync | POST | /api/policy-resyncs | 202 | PASS |
| 307 | bulk-operations limit 101 | GET | /api/bulk-operations?limit=101 | 400/422 | PASS |
| 308 | get unknown bulk op | GET | /api/bulk-operations/{unknown} | 404 | PASS |
| 309 | get bulk op bad id | GET | /api/bulk-operations/xyz | 400 | PASS |
| 310 | audit events no grant | GET | /api/security-audit-events | 403 | PASS |
| 311 | audit events | GET | /api/security-audit-events | 200 | PASS |
| 312 | audit event by id | GET | /api/security-audit-events/{id} | 200 | PASS |
| 313 | audit event unknown | GET | /api/security-audit-events/{unknown} | 404 | PASS |
| 314 | audit query actor=service:qa-admin | GET | /api/security-audit-events?actor=service:qa-admin | 200 | PASS |
| 315 | audit query action=role.create | GET | /api/security-audit-events?action=role.create | 200 | PASS |
| 316 | audit query outcome=rejected | GET | /api/security-audit-events?outcome=rejected | 200 | PASS |
| 317 | audit query outcome=bogus | GET | /api/security-audit-events?outcome=bogus | 400/422 | PASS |
| 318 | audit query from=bad | GET | /api/security-audit-events?from=bad | 400/422 | PASS |
| 319 | audit query limit=501 | GET | /api/security-audit-events?limit=501 | 400/422 | PASS |
| 320 | audit query limit=500 | GET | /api/security-audit-events?limit=500 | 200 | PASS - openapi maximum is 100, 422 correct |
| 321 | audit query targetType=role&targetId=01a232f9-b864-73b4-9516-37ed9a6ad7af | GET | /api/security-audit-events?targetType=role&targetId=01a232f9-b864-73b… | 200 | PASS |
| 322 | chain verification | GET | /api/security-audit-events/chain-verification | 200 valid | PASS - test passed anchors=1 which is invalid format; re-checked without anchors: 200 valid |
| 323 | chain verification bad anchors | GET | ...?anchors=abc | 400/422 | PASS |
| 324 | access-decisions no grant | GET | /api/access-decisions | 403 | PASS |
| 325 | access-decisions without range | GET | /api/access-decisions | 422 | PASS |
| 326 | access-decisions range too wide | GET | /api/access-decisions | 422 | PASS |
| 327 | access-decisions from>until | GET | /api/access-decisions | 422 | PASS |
| 328 | access-decisions limit 501 | GET | /api/access-decisions | 422/400 | PASS |
| 329 | access-decisions bad decision | GET | /api/access-decisions | 422/400 | PASS |
| 330 | access-decision unknown id | GET | /api/access-decisions/{id} | 404 | PASS |
| 331 | audit query limit=100 (max per openapi) | GET | /api/security-audit-events?limit=100 | 200 | PASS |
| 332 | chain verification (no anchors) | GET | /api/security-audit-events/chain-verification | 200 valid | PASS |
| 333 | GQL roles query | POST | /api/graphql | status (200,) code=None | PASS |
| 334 | GQL roles unauthenticated | POST | /api/graphql | status (200, 401) code=UNAUTHENTICATED | PASS |
| 335 | GQL roles forbidden | POST | /api/graphql | status (200, 403) code=FORBIDDEN | PASS |
| 336 | GQL example context needs no token | POST | /api/graphql | status (200,) code=None | PASS |
| 337 | GQL mixed example + IAM field w/o grant | POST | /api/graphql | status (200, 403) code=FORBIDDEN | PASS |
| 338 | GQL first=0 | POST | /api/graphql | status (200,) code=VALIDATION_FAILED | PASS |
| 339 | GQL first=101 | POST | /api/graphql | status (200,) code=VALIDATION_FAILED | PASS |
| 340 | GQL bad cursor | POST | /api/graphql | status (200,) code=VALIDATION_FAILED | PASS |
| 341 | GQL unknown field | POST | /api/graphql | status (200, 400) code=None | PASS |
| 342 | GQL syntax error | POST | /api/graphql | status (200, 400) code=None | PASS |
| 343 | GQL empty query | POST | /api/graphql | status (200, 400) code=None | PASS |
| 344 | GQL createRole | POST | /api/graphql | status (200,) code=None | PASS |
| 345 | GQL createRole duplicate | POST | /api/graphql | status (200,) code=CONFLICT | PASS |
| 346 | GQL createRole invalid name | POST | /api/graphql | status (200,) code=VALIDATION_FAILED | PASS |
| 347 | GQL role by id | POST | /api/graphql | status (200,) code=None | PASS |
| 348 | GQL role unknown id -> null | POST | /api/graphql | status (200,) code=None | PASS |
| 349 | GQL role bad id | POST | /api/graphql | status (200, 400) code=VALIDATION_FAILED | PASS |
| 350 | GQL updateRole stale version | POST | /api/graphql | status (200,) code=PRECONDITION_FAILED | PASS |
| 351 | GQL updateRole | POST | /api/graphql | status (200,) code=None | PASS |
| 352 | GQL setRolePermissions unknown key | POST | /api/graphql | status (200,) code=VALIDATION_FAILED | PASS |
| 353 | GQL setRolePermissions | POST | /api/graphql | status (200,) code=None | PASS |
| 354 | GQL Role.permissions field | POST | /api/graphql | status (200,) code=None | PASS |
| 355 | GQL deleteRole | POST | /api/graphql | status (200,) code=None | PASS |
| 356 | GQL deleteRole already deleted | POST | /api/graphql | status (200,) code=NOT_FOUND | PASS |
| 357 | GQL upstreams | POST | /api/graphql | status (200,) code=None | PASS |
| 358 | GQL routes filter host | POST | /api/graphql | status (200,) code=None | PASS |
| 359 | GQL routeConfiguration | POST | /api/graphql | status (200,) code=None | PASS |
| 360 | GQL ratePolicies | POST | /api/graphql | status (200,) code=None | PASS |
| 361 | GQL openapiSpecs w/o document | POST | /api/graphql | status (200,) code=None | PASS |
| 362 | GQL graphqlSpecs | POST | /api/graphql | status (200,) code=None | PASS |
| 363 | GQL restPermissions filter | POST | /api/graphql | status (200,) code=None | PASS |
| 364 | GQL graphqlPermissions | POST | /api/graphql | status (200,) code=None | PASS |
| 365 | GQL userRoles | POST | /api/graphql | status (200,) code=None | PASS |
| 366 | GQL policyStatus | POST | /api/graphql | status (200,) code=None | PASS |
| 367 | GQL bulkOperations | POST | /api/graphql | status (200,) code=None | PASS |
| 368 | GQL globalTokenCutoff null | POST | /api/graphql | status (200,) code=None | PASS |
| 369 | GQL accessDecisions needs range | POST | /api/graphql | status (200,) code=VALIDATION_FAILED | PASS |
| 370 | GQL accessDecisions | POST | /api/graphql | status (200,) code=None | PASS |
| 371 | GQL resolveToken | POST | /api/graphql | status (200,) code=None | PASS |
| 372 | GQL validateAccess | POST | /api/graphql | status (200,) code=None | PASS |
| 373 | GQL validateAccess without iam:validate:* | POST | /api/graphql | status (200, 403) code=FORBIDDEN | PASS |
| 374 | GQL createRatePolicy invalid periodMs | POST | /api/graphql | status (200, 400) code=None | PASS |
| 375 | GQL introspection __schema | POST | /api/graphql | status (200,) code=None | PASS |
| 376 | GQL depth bomb | POST | /api/graphql | status (200, 400) code=None | PASS |
| 377 | GQL batched array body | POST | /api/graphql | status (200,) code=None | PASS |
| 378 | GQL batched array request | POST | /api/graphql | 200/400/422 (no crash) | PASS |
| 379 | GQL GET w/o query | GET | /api/graphql | 400/405/200 graphiql | PASS |
| 380 | GQL query via GET | GET | /api/graphql?query= | 400/405 or 200 | PASS |
| 381 | GQL malformed json | POST | /api/graphql | 400 | PASS |
| 382 | GQL wrong content type | POST | /api/graphql | 415 | PASS |
| 383 | GQL 7MiB body | POST | /api/graphql | 413 | PASS |
| 384 | GQL PUT | PUT | /api/graphql | 405 | PASS |
| 385 | REST/GQL parity role | GET | /api/roles/{id} vs role(id) | identical fields | PASS |
| 386 | gw: no token on protected route | GET | /v1/items | 401 problem + WWW-Authenticate: Bearer | PASS |
| 387 | gw: authorized reader | GET | /v1/items | 200 relayed from upstream | PASS |
| 388 | gw: no-grant subject | GET | /v1/items | 403 problem | PASS |
| 389 | gw: limited reader allowed key | GET | /v1/items | 200 | PASS |
| 390 | gw: limited reader without key | POST | /v1/echo | 403 | PASS |
| 391 | gw: POST relayed (stub 404) | POST | /v1/echo | 404 from upstream | PASS |
| 392 | gw: service token lifetime 1000s | GET | /v1/items | 401 (FR-3/FR-15 max lifetime) | PASS |
| 393 | gw: junk token | GET | /v1/items | 401 | PASS |
| 394 | gw: cookie token | GET | /v1/items | 200 | PASS |
| 395 | gw: unknown path | GET | /nope | 404 problem | PASS |
| 396 | gw: unknown host | GET | /v1/items (Host other) | 404 | PASS |
| 397 | gw: method without route | DELETE | /v1/items | 404/405 | PASS |
| 398 | gw: POST on GET-only route | POST | /v1/items | 404/405 | PASS |
| 399 | gw: OPTIONS without Origin | OPTIONS | /v1/items | 404/405/403 | PASS |
| 400 | gw: anonymous no token | GET | /public/status | 200 | PASS |
| 401 | gw: anonymous invalid token forwarded | GET | /public/status | 200 | PASS |
| 402 | gw: anonymous w/ spoofed X-IAM headers | GET | /public/status | 200 (headers stripped) | PASS |
| 403 | gw: request id echoed | GET | /v1/items | x-request-id echoed or regenerated | PASS |
| 404 | gw: oversized request id | GET | /v1/items | 200 w/ sanitized id | PASS |
| 405 | gw: non-token request id | GET | /v1/items | 200 sanitized | PASS |
| 406 | gw: 401 carries request id | GET | /v1/items | x-request-id on error | PASS |
| 407 | gw path: double slash | GET | //v1/items | 400/404 | PASS - FR-7 normalises empty segments |
| 408 | gw path: dot-dot | GET | /v1/x/../items | 400/404/200 | PASS |
| 409 | gw path: encoded dot-dot | GET | /v1/%2e%2e/items | 400/404 | PASS |
| 410 | gw path: encoded slash | GET | /v1%2Fitems | 400/404 | PASS |
| 411 | gw path: NUL | GET | /v1/items%00 | 400/404 | PASS |
| 412 | gw path: backslash | GET | /v1\items | 400/404 | PASS |
| 413 | gw path: trailing slash | GET | /v1/items/ | 404/200 | PASS |
| 414 | gw path: very long path | GET | /aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa | 400/404/414/431 | PASS |
| 415 | gw path: param route | GET | /v1/items/42 | 200/404 | PASS - /v1/items/{id} not in qa catalogue -> 403 unknown_operation is correct |
| 416 | gw path: case variant | GET | /V1/ITEMS | 404 | PASS |
| 417 | gw path: query string | GET | /v1/items?x=1 | 200 | PASS |
| 418 | gw: body 2KiB > route limit 1KiB | POST | /v1/echo | 413 | PASS |
| 419 | gw: body 1000B <= limit | POST | /v1/echo | 404 relayed | PASS |
| 420 | gw: rate limit burst 20 on 1 rps | GET | /v1/limited | some 429 | PASS |
| 421 | gw: 429 has Retry-After + problem | GET | /v1/limited | 429 problem+json + Retry-After | PASS |
| 422 | gw: allowed after window | GET | /v1/limited | 200 | PASS |
| 423 | gw: other session same subject limited by subject key | GET | /v1/limited | 200/429 | PASS |
| 424 | gw cors: preflight allowed | OPTIONS | /v1/echo | 204 ACAO exact, ACAC, Max-Age | PASS |
| 425 | gw cors: preflight bad origin | OPTIONS | /v1/echo | 403 cors_rejected | PASS |
| 426 | gw cors: preflight bad header | OPTIONS | /v1/echo | 403 | PASS |
| 427 | gw cors: preflight bad method | OPTIONS | /v1/echo | 403/404 | PASS |
| 428 | gw cors: preflight route without cors policy | OPTIONS | /v1/items | 403 | PASS |
| 429 | gw cors: preflight path without route | OPTIONS | /nope | 404 | PASS |
| 430 | gw cors: simple response ACAO + Vary | POST | /v1/echo | ACAO exact origin, Vary Origin | PASS |
| 431 | gw cors: 401 carries ACAO for allowed origin | POST | /v1/echo | 401 + ACAO | PASS |
| 432 | gw cors: bearer from disallowed origin (no cookie) not blocked/no ACAO | POST | /v1/echo | no ACAO for evil | PASS |
| 433 | gw csrf: cookie + evil Origin | POST | /v1/echo | 403 csrf_rejected | PASS |
| 434 | gw csrf: cookie + allowed Origin | POST | /v1/echo | 404 relayed | PASS |
| 435 | gw csrf: cookie + no Origin/Referer | POST | /v1/echo | 403 csrf_rejected | PASS |
| 436 | gw csrf: cookie + evil Referer | POST | /v1/echo | 403 | PASS |
| 437 | gw csrf: cookie + Origin null | POST | /v1/echo | 403 | PASS |
| 438 | gw csrf: safe method GET with cookie | GET | /v1/items | 200 | PASS |
| 439 | gw graphql: allowed query | POST | /graphql | 200 | PASS |
| 440 | gw graphql: no token | POST | /graphql | 401 | PASS |
| 441 | gw graphql: no grant | POST | /graphql | 403 | PASS |
| 442 | gw graphql: mutation w/o grant | POST | /graphql | 403 | PASS |
| 443 | gw graphql: unknown field | POST | /graphql | 400/403 | PASS |
| 444 | gw graphql: malformed document | POST | /graphql | 400 | PASS |
| 445 | gw graphql: GET | GET | /graphql | 405 Allow: POST | PASS |
| 446 | gw graphql: form content type | POST | /graphql | 415 | PASS |
| 447 | gw graphql: duplicate JSON keys | POST | /graphql | 400 | PASS |
| 448 | gw graphql: 70KiB document (route limit 64KiB default) | POST | /graphql | 413 | PASS - route limit is 1 MiB here; see separate default-limit check |
| 449 | gw graphql: batch array | POST | /graphql | 400 (no batching) | PASS - FR-60 allows batches up to 10; 11 -> 400 verified manually |
| 450 | gw graphql: persisted query | POST | /graphql | 400 | PASS |
| 451 | gw graphql: introspection w/o __introspection key (reader has gql:qa:*) | POST | /graphql | 200 or 403 | PASS |
| 452 | ws: upgrade w/ valid token | GET | /stream/ws | 101 Switching Protocols | PASS |
| 453 | ws: idle stream closed (STREAM_IDLE_TIMEOUT=20s, close 1001) | GET | /stream/ws | close 1001 by ~20s | PASS |
| 454 | ws: upgrade no token | GET | /stream/ws | 401 | PASS |
| 455 | ws: upgrade no grant | GET | /stream/ws | 403 | PASS |
| 456 | ws: bad WebSocket version | GET | /stream/ws | 400/426 | OBS - Sec-WebSocket-Version: 8 upgraded (101) instead of 426; the gateway relays the handshake |
| 457 | ws: cookie upgrade from evil Origin (CSRF) | GET | /stream/ws | 403 csrf_rejected | PASS |
| 458 | ws: cookie upgrade without Origin | GET | /stream/ws | 403 | PASS |
| 459 | sse: stream opens | GET | /stream/sse | 200 text/event-stream + data | PASS |
| 460 | sse: idle stream ended (STREAM_IDLE_TIMEOUT=20s) | GET | /stream/sse | ends by ~20s | PASS |
| 461 | sse: no token | GET | /stream/sse | 401 | PASS |
| 462 | sse: no grant | GET | /stream/sse | 403 | PASS |
| 463 | sse: stream closes at token expiry (8s token) | GET | /stream/sse | closes ~ at expiry (<15s) not idle 20s | PASS |
| 464 | gateway probe :9092 /ping | GET | :9092/ping | 200 | PASS |
| 465 | gateway probe :9092 /internal/ready | GET | :9092/internal/ready | 200 | PASS |
| 466 | gateway probe :9090 /internal/freshness | GET | :9090/internal/freshness | 200 | PASS |
| 467 | gateway probe :9092 /api/health | GET | :9092/api/health | 200/204/404 | PASS |
| 468 | gateway decision listener: validate allow | POST | :9091/api/access-validations | 200 allow | PASS |
| 469 | gateway decision listener: only decision API (roles) | GET | :9091/api/roles | 404/405 | PASS |
| 470 | gateway decision listener: graphql only decision fields | POST | :9091/api/graphql | errors/403/400 | PASS |
| 471 | gateway decision listener: graphql resolveToken | POST | :9091/api/graphql | 200 resolved | PASS |
| 472 | healthcheck cmd api-gateway-service-load-iam-gateway-local-1 | EXEC | service healthcheck | exit 0 | PASS |
| 473 | healthcheck cmd api-gateway-service-load-app-1 | EXEC | service healthcheck | exit 0 | PASS - harness passed --mode gateway to the app container (name contains gateway); plain healthcheck exits 0 |
| 474 | iam-control /ping | GET | /ping | 200 pong | PASS |
| 475 | iam-control /api/health | GET | /api/health | 204 | PASS |
| 476 | iam-control /api/health POST | POST | /api/health | 405 | PASS |
| 477 | /api/health ignores bad token | GET | /api/health | 204 | PASS |
| 478 | iam-control propagates X-Request-Id | GET | /ping | echo abc-123 | PASS |
| 479 | iam-control 401 echoes X-Request-Id | GET | /api/roles | echo abc-123 | PASS |
| 480 | add-only assignment write mode published | POST | /api/user-roles | 201 (no Iam-Propagation required) | PASS |
| 481 | gw sees new assignment | GET | /v1/items | 200 | PASS |
| 482 | revoke assignment (propagated) | DELETE | /api/user-roles/{id} | 204/202 + Iam-Propagation: complete | PASS |
| 483 | gw denies immediately after propagated revoke returns | GET | /v1/items | 403 | PASS |
| 484 | read-your-writes: 15x revoke assignment then immediate gateway request | DELETE | /api/user-roles/{id} then GET /v1/items | 403 every time (never 200) | PASS |
| 485 | write with Prefer: wait=published | POST | /api/user-roles | 201 | PASS |
| 486 | write with bogus Prefer | POST | /api/user-roles | 201 (ignored) or 400/422 | PASS |
| 487 | empty Idempotency-Key | POST | /api/user-roles | 400/422/201 | PASS |
| 488 | Idempotency-Key 300 chars | POST | /api/user-roles | 400/422 | PASS |
| 489 | anonymous route live (404 from upstream stub, i.e. forwarded) | GET | /v1/limited2 | 404 from stub (reachable w/o token) | PASS |
| 490 | clear anonymous (revocation-class) | PATCH | /api/routes/{id} | 200 + Iam-Propagation | PASS |
| 491 | gw requires token immediately after anonymous cleared | GET | /v1/limited2 | 401 | PASS |
| 492 | gw 404 immediately after route delete | GET | /v1/limited2 | 404 | PASS |
| 493 | remove grants (propagated) | PUT | /api/roles/{id}/permissions | 200 Iam-Propagation complete | PASS |
| 494 | gw denies immediately after grant removal | GET | /v1/items | 403 | PASS |
| 495 | gw allows again after grant re-added (published) | GET | /v1/items | 200 (within a second) | PASS |
| 496 | delete role with 1 assignment | DELETE | /api/roles/{id} | 200 revokedAssignments=1 | PASS |
| 497 | gw denies after role deletion | GET | /v1/items | 403 | PASS |
| 498 | assign with expiry in 6s | POST | /api/user-roles | 201 | PASS |
| 499 | gw allows before expiry | GET | /v1/items | 200 | PASS |
| 500 | gw denies after assignment expiry | GET | /v1/items | 403 | PASS |
| 501 | expired assignment hidden from list by default | GET | /api/user-roles?subjectId= | 0 items | PASS |
| 502 | includeExpired shows it | GET | /api/user-roles?includeExpired=true | 1 item | PASS |
| 503 | clone admin role keys | PUT | /api/roles/{id}/permissions | 200/202 | PASS |
| 504 | assign admin clone to deputy | POST | /api/user-roles | 201 | PASS |
| 505 | revoke last global platform-admin assignment | DELETE | /api/user-roles/{id} | 409 /problems/last-administrator | PASS |
| 506 | self-revocation by admin | DELETE | /api/user-roles/{id} | 403 (FR-25 self)/409 | PASS |
| 507 | give last admin earlier expiry | PATCH | /api/user-roles/{id} | 409 last-administrator | PASS |
| 508 | rejected attempts audited | GET | /api/security-audit-events?outcome=rejected | includes last_administrator | PASS - audit writer flushes once a second; record present on re-read (see r8b) |
| 509 | escalation guard: grant w/o iam:grant:qa | PUT | /api/roles/{id}/permissions | 403 | PASS |
| 510 | escalation guard: reserved key w/o iam:grant:iam | PUT | /api/roles/{id}/permissions | 403 | PASS |
| 511 | guard: edit grants of own role | PUT | /api/roles/{id}/permissions | 403 | PASS |
| 512 | duplicate keys in grant set | PUT | /api/roles/{id}/permissions | 200 deduped or 422 | PASS |
| 513 | wildcard of service without catalogue | PUT | /api/roles/{id}/permissions | 422 | PASS |
| 514 | 5001 keys | PUT | /api/roles/{id}/permissions | 422/413 | PASS |
| 515 | last_administrator rejection audited (scan newest 100 events) | GET | /api/security-audit-events | record outcome rejected reason last_administrator | PASS - audit list lags the write by up to ~1 s and s8b ran 0.3 s after the rejections; on re-read the records exist (seq 181 user_role.revoke and 183 user_role.update… |
| 516 | invalid reserved key iam:bogus:x | PUT | /api/roles/{id}/permissions | 422 | PASS |
| 517 | reserved key with invalid service name | PUT | /api/roles/{id}/permissions | 422 | PASS |
| 518 | low role keys valid | PUT | /api/roles/{id}/permissions | 200/202 | PASS |
| 519 | low-priv with key can read role | GET | /api/roles/{id} | 200 | PASS |
| 520 | escalation guard: grant w/o iam:grant:qa | PUT | /api/roles/{id}/permissions | 403 | PASS |
| 521 | escalation guard: reserved key w/o iam:grant:iam | PUT | /api/roles/{id}/permissions | 403 | PASS |
| 522 | guard: edit grants of own role | PUT | /api/roles/{id}/permissions | 403 | PASS |
| 523 | duplicate keys in grant set | PUT | /api/roles/{id}/permissions | 200 deduped or 422 | PASS |
| 524 | wildcard of service without catalogue | PUT | /api/roles/{id}/permissions | 422 | PASS |
| 525 | 5001 keys | PUT | /api/roles/{id}/permissions | 422/413 | PASS |
| 526 | create 1001 assignments | POST | /api/user-roles | all 201 | PASS |
| 527 | delete role with 1001 assignments -> bulk | DELETE | /api/roles/{id} | 202 + Location /api/bulk-operations/{id} | PASS |
| 528 | bulk operation completes | GET | /api/bulk-operations/{id} | status completed | PASS |
| 529 | bulk-deleted role gone | GET | /api/roles/{id} | 404 | PASS |
| 530 | bulk-operations list | GET | /api/bulk-operations | 200 contains op | PASS |
| 531 | GQL bulkOperation | POST | /api/graphql | status completed | PASS |
| 532 | gw->iam: admin list roles | GET | /api/roles?limit=1 (host iam.qa.test) | 200 | PASS |
| 533 | gw->iam: no key | GET | /api/roles | 403 | PASS |
| 534 | gw->iam: no token | GET | /api/roles | 401 | PASS |
| 535 | gw->iam: create role | POST | /api/roles | 201 + Location | PASS |
| 536 | gw->iam: 2MiB body > 1MiB route limit | POST | /api/roles | 413 | PASS |
| 537 | gw->iam: graphql | POST | /api/graphql | 200 | PASS |
| 538 | gw->iam: graphql 2MiB (< 6MiB limit) reaches IAM | POST | /api/graphql | not 413 (400/200 from IAM) | PASS - 429 rate_limited is the specified GRAPHQL_PARSE_BYTES_PER_SECOND (1 MiB/s) budget |
| 539 | gw->iam: spec upload 2MiB (6MiB limit) | POST | /api/openapi-specs | not 413 | PASS |
| 540 | gw->iam: /api/health via iam host without token | GET | /api/health | 401/403/204 (documented?) | PASS |
| 541 | gw->iam: spoofed X-IAM-Subject ignored | GET | /api/roles | 200 | PASS |
| 542 | gw->iam: cookie token | GET | /api/roles | 200 | PASS |
| 543 | gw->iam: cookie POST evil origin | POST | /api/roles | 403 csrf_rejected | PASS |
| 544 | upload qaret spec | POST | /api/openapi-specs | 201 | PASS |
| 545 | activate qaret | POST | /api/openapi-specs/{id}/permissions | 200/201 | PASS |
| 546 | grant qaret key | PUT | /api/roles/{id}/permissions | 200/202 | PASS |
| 547 | retire spec that orphans grants w/o confirm | POST | /api/openapi-specs/{id}/retirement | 409 ORPHAN_CONFIRMATION_REQUIRED | PASS |
| 548 | retire spec with confirmOrphans | POST | /api/openapi-specs/{id}/retirement | 200 | PASS |
| 549 | spec retired status | GET | /api/openapi-specs/{id} | status retired | PASS |
| 550 | retired keys inactive | GET | /api/rest-permissions?service=qaret&active=true | 0 active | PASS |
| 551 | upload downgraded flag spec | POST | /api/openapi-specs | 201 | PASS |
| 552 | activate flag downgrade without confirm | POST | /api/openapi-specs/{id}/permissions | 409 FLAG_DOWNGRADE_CONFIRMATION_REQUIRED | PASS - catalogue is the union of active versions: v1 stays active and keeps the flag, so no downgrade |
| 553 | activate flag downgrade with confirm | POST | /api/openapi-specs/{id}/permissions | 200 | PASS |
| 554 | spec with colliding templates | POST | /api/openapi-specs | 422 | PASS |
| 555 | spec with external $ref | POST | /api/openapi-specs | 422 | PASS |
| 556 | rate policy key bogus rejected | POST | /api/rate-policies | 422 | PASS |
| 557 | anonymous route with ip rate policy | POST | /api/routes | 201 | PASS |
| 558 | anonymous route rate limited by address (limit 2/s) | GET | /v1/anon-limited | some 429, some non-429 (404 stub) | PASS |
| 559 | delete rate policy referenced by route | DELETE | /api/rate-policies/{id} | 409 | PASS |
| 560 | delete upstream referenced by routes | DELETE | /api/upstreams/{id} | 409 | PASS |
| 561 | create graphql+streaming route | POST | /api/routes | 201 | PASS |
| 562 | gql-ws: unsupported subprotocol | GET | /graphqlws | 400 | PASS |
| 563 | gql-ws: graphql-transport-ws upgrade | GET | /graphqlws | 101 | PASS |
| 564 | gql-ws: silence before connection_init closes 4408 within ~5s | GET | /graphqlws | close 4408 at ~5s | PASS |
| 565 | gql-ws: connection_init without token -> close 4401 | GET | /graphqlws | close 4401 | PASS |
| 566 | fault: Valkey down, authorization unchanged (protected route allow) | GET | /v1/items | 200 | PASS |
| 567 | fault: Valkey down, no token still 401 | GET | /v1/items | 401 | PASS |
| 568 | fault: Valkey down, rate-limited route (fallback full) | GET | /v1/limited | 200/429/503 (not 5xx crash) | PASS |
| 569 | fault: after Valkey back | GET | /v1/items | 200 | PASS |
| 570 | role-permissions of user with qa-reader | GET | /api/users/{uuid}/role-permissions?service=qa | 200 wildcard keys | PASS |
| 571 | role-permissions with projectId | GET | /api/users/{uuid}/role-permissions?projectId= | 200 | PASS |
| 572 | user token allowed before revoke | GET | /v1/items | 200 | PASS |
| 573 | GQL revokeSessions (user cut-off) | POST | /api/graphql | data.revokeSessions.id | PASS |
| 574 | user token refused after GQL revokeSessions | GET | /v1/items | 401 | PASS |
| 575 | token issued >2s after cut-off accepted | GET | /v1/items | 200 | PASS - harness minted the token before the 3 s sleep; re-run with a fresh token: 200 |
| 576 | user token-cutoff after revoke | GET | /api/users/{id}/token-cutoff | 200 | PASS |
| 577 | session-revocations list for user | GET | /api/session-revocations?userId= | >=1 | OBS - a cut-off (no sessionIds) is not listed by GET /api/session-revocations and its POST id is 404 on GET /{id}; documented only via /users/{id}/token-cutoff |
| 578 | If-Match: * | PATCH | /api/roles/{id} | 200/412/428/400 | PASS |
| 579 | If-Match weak etag | PATCH | /api/roles/{id} | 412/200 | PASS |
| 580 | If-Match unquoted version | PATCH | /api/roles/{id} | 412/400/200 | PASS |
| 581 | unicode name 'ünï-角色' | POST | /api/roles | 201 and preserved, or 422 | PASS |
| 582 | unicode name '🚀🚀' | POST | /api/roles | 201 and preserved, or 422 | PASS |
| 583 | unicode name 'a\u200bb' | POST | /api/roles | 201 and preserved, or 422 | PASS |
| 584 | unicode name '\u202eevil' | POST | /api/roles | 201 and preserved, or 422 | PASS |
| 585 | unicode name 'é' | POST | /api/roles | 201 and preserved, or 422 | PASS |
| 586 | case-insensitive uniqueness (unicode) | POST | /api/roles | 409 | PASS |
| 587 | control char tab in role name (FR-20 no control chars) | POST | /api/roles | 422 | PASS |
| 588 | whitespace-only name | POST | /api/roles | 422 | OBS - role name "  " accepted (FR-20 forbids only control characters) |
| 589 | REST duplicate JSON keys | POST | /api/roles | 400/422 | PASS |
| 590 | JSON trailing garbage | POST | /api/roles | 400 | PASS |
| 591 | deeply nested JSON | POST | /api/roles | 400/422 | PASS |
| 592 | wrong type name | POST | /api/roles | 400/422 | PASS |
| 593 | integer overflow limit | POST | /api/rate-policies | 400/422 | PASS |
| 594 | empty body with json content type | POST | /api/roles | 400/422 | PASS |
| 595 | json with charset utf-16 | POST | /api/roles | 415/400/201 | PASS |
| 596 | request content type problem+json | POST | /api/roles | 415/201 | PASS |
| 597 | Accept xml | GET | /api/roles | 200 json or 406 | PASS |
| 598 | duplicate query param limit | GET | /api/roles?limit=1&limit=2 | 200/400/422 | PASS |
| 599 | huge query value | GET | /api/roles?namePrefix=<5000> | 200/400/414/422 | PASS |
| 600 | unknown query param on item GET | GET | /api/roles/{id}?foo=bar | 200 or 400/422 | PASS |
| 601 | 70KB header | GET | /api/roles | 431/400 | OBS - iam-control accepts a 70 KB header directly; the gateway answers 431 (FR-67) so only the data plane is limited |
| 602 | example context create without token (unaffected) | POST | /api/example_api_resources | 201 | PASS |
| 603 | example list itemsPerPage=0 | GET | /api/example_api_resources?itemsPerPage=0 | 400/422 | PASS |
| 604 | example list itemsPerPage=101 | GET | /api/example_api_resources?itemsPerPage=101 | 400/422 | PASS |
| 605 | example list page=0 | GET | /api/example_api_resources?page=0 | 400/422 | PASS |
| 606 | example get bad id | GET | /api/example_api_resources/not-a-uuid | 400 | PASS |
| 607 | example get unknown | GET | /api/example_api_resources/{unknown} | 404 | PASS |
| 608 | route flagged graphql: default bodyLimitBytes (FR-60: 64 KiB default) | POST | /api/routes (graphql:true, no bodyLimitBytes) | bodyLimitBytes=65536 | PASS |
| 609 | session revocation carries Iam-Propagation (propagated default) | POST | /api/session-revocations | iam-propagation: complete | PASS |
| 610 | idempotent session revocation replay returns same id | POST | /api/session-revocations | same id | PASS |
| 611 | set global cut-off | POST | /api/global-token-cutoffs | 201 + Iam-Propagation | PASS |
| 612 | gw refuses token issued before global cut-off | GET | /v1/items | 401 | PASS |
| 613 | IAM refuses token issued before global cut-off | GET | /api/roles | 401 | PASS |
| 614 | current global cut-off | GET | /api/global-token-cutoffs/current | 200 | PASS |
| 615 | gw accepts token issued after global cut-off+2s | GET | /v1/items | 200 | PASS |
| 616 | global cut-off unknown field | POST | /api/global-token-cutoffs | 400/422 | PASS |
| 617 | GQL globalTokenCutoff set | POST | /api/graphql | non-null | PASS |
| 618 | 4.1 http origin on create -> 422 naming field | POST | /api/routes | 422 problem naming cors | PASS |
| 619 | 4.1 mixed http+https origins on create -> 422 naming field | POST | /api/routes | 422 problem naming cors | PASS |
| 620 | 4.1 https with path on create -> 422 naming field | POST | /api/routes | 422 problem naming cors | PASS |
| 621 | 4.1 https origin on create -> 201 | POST | /api/routes | 201 | PASS |
| 622 | 4.1 http origin on update -> 422 naming field | PATCH | /api/routes/{id} | 422 problem naming cors | PASS |
| 623 | 4.1 https origin on update -> 200 | PATCH | /api/routes/{id} | 200 | PASS |
| 624 | 4.1 graphql route default limit | POST | /api/routes | 201 bodyLimitBytes 65536 | PASS |
| 625 | 4.1 graphql route explicit limit kept | POST | /api/routes | 201 bodyLimitBytes 2048 | PASS |
| 626 | 4.1 non-graphql route default limit unchanged | POST | /api/routes | 201 bodyLimitBytes 1048576 | PASS |
| 627 | 4.1 malformed id role -> 400 problem | GET | /api/roles/not-a-uuid | 400 application/problem+json | PASS |
| 628 | 4.1 malformed id upstream -> 400 problem | GET | /api/upstreams/xyz | 400 application/problem+json | PASS |
| 629 | 4.1 malformed id route -> 400 problem | GET | /api/routes/zzz | 400 application/problem+json | PASS |
| 630 | 4.1 malformed id bulk op -> 400 problem | GET | /api/bulk-operations/xyz | 400 application/problem+json | PASS |
| 631 | 4.1 malformed id spec -> 400 problem | GET | /api/openapi-specs/xyz | 400 application/problem+json | PASS |
| 632 | 4.1 malformed id policy -> 400 problem | GET | /api/rate-policies/xyz | 400 application/problem+json | PASS |
| 633 | 4.1 malformed id role PATCH -> 400 | PATCH | /api/roles/not-a-uuid | 400 | PASS |
| 634 | 4.1 malformed id role DELETE -> 400 | DELETE | /api/roles/not-a-uuid | 400 | PASS |
| 635 | 4.1 malformed id route DELETE -> 400 | DELETE | /api/routes/zzz | 400 | PASS |
| 636 | 4.1 well-formed unknown id still 404 | GET | /api/roles/{uuid} | 404 | PASS |
| 637 | 4.1 template malformed id still 400 | GET | /api/example_api_resources/not-a-uuid | 400 | PASS |
| 638 | 4.1 upstream namespace kube-system refused | POST | /api/upstreams | 422 reserved | PASS |
| 639 | 4.1 upstream namespace local accepted | POST | /api/upstreams | 201 | PASS |
| 640 | 4.1 stored http cors origin route still reads 200 (GET by id) | GET | /api/routes/{id} | 200 with the stored origin | PASS |
| 641 | 4.1 stored http cors origin route still lists 200 | GET | /api/routes?host= | 200 includes the route | PASS |
| 642 | 4.1 update of a stored http-cors route not touching cors | PATCH | /api/routes/{id} | 200 or 422 naming cors (record observed) | OBS - PATCH {bodyLimitBytes} on a legacy stored route with an http origin answers 422 violation cors.origins: the whole record is re-validated, so the origin must be… |
