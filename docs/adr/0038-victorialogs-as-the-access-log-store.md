# 0038. VictoriaLogs as a store of the access log

Status: proposed. The cluster tests let the gateway push to a VictoriaLogs and `iam-control` read a decision back through its API ([k3d.md](../k3d.md)); accepted when the same has been seen in the test cluster.

Planning decisions: Stories 16.4 and 16.15 of `specs/29-k8s-migration/epics.md` and requirements FR-50, FR-52 and NFR-24 of the `prd.md` of `specs/8-iam-scaffolding-and-spikes/`. It amends the store of [ADR 0019](0019-security-audit-log-and-access-decision-log.md). The planning bundle calls this record 0036.

## Context

The gateway pushes the audit lane of the access log to Loki, and `iam-control` reads it back for the access-decision queries. The VilnaCRM clusters run VictoriaLogs and no Loki. VictoriaLogs accepts the push format of Loki, but its query language and its answers differ.

## Decision

- `ACCESS_LOG_STORE` selects the store: `loki`, the default, or `victorialogs`. An unknown value fails at start-up.
- The push stays the one that exists. With `victorialogs`, `LOKI_PUSH_URL` names the Loki-compatible endpoint of VictoriaLogs.
- `LOKI_TENANT_ID` means the tenant of the selected store. VictoriaLogs accepts numbers only (`N` or `N:N`), so with `victorialogs` the default is `0` and a name fails at start-up. `iam-gateway` reads `ACCESS_LOG_STORE` for this reason too. A query names the tenant in the headers `AccountID` and `ProjectID`, because VictoriaLogs reads `X-Scope-OrgID` for a push only and would otherwise answer from tenant `0:0`.
- VictoriaLogs splits each pushed JSON line into fields, and the adapter reads those fields. The server therefore keeps the default of its flag `-loki.disableMessageParsing`.
- Decisions with the same time are ordered by `decision_id`, so a page boundary between them loses and repeats none.
- The query side has one adapter per store behind the same port, so the REST and GraphQL answers, the time range limit, the page order and the 503 and 504 cases are the same with either.
- Ids stay out of the stream labels in both stores.
- Retention, in three places:

  | Place | Holds | For |
  | --- | --- | --- |
  | VictoriaLogs | the full record of the audit lane, which the API searches | 3 days in prod, 2 in test |
  | the locked archive of the platform | one short line for each record of both lanes | at least 400 days |
  | the security audit log in PostgreSQL (ADR 0019) | every change of the policy and every refused attempt | at least 400 days; the service deletes none |

  A query may span 72 hours in prod and 48 in test (`ACCESS_LOG_QUERY_MAX_RANGE`), because no store holds more.
- `iam-gateway` writes the archive line to standard output, beside the push. The collector of the platform finds it by the field `audit_event` and keeps the fields of its contract only. The line names the lane, and holds no path, no host and no part of a credential. The push stays, because only its answer tells the gateway that a record arrived (audit-or-deny).
- A value of a query filter reaches the store only as a quoted literal. The adapter builds the query; no caller text is part of its syntax.

## Consequences

- One store runs in the clusters, and the development stack keeps Loki.
- The API answers for the last days only. An older decision is found in the archive by hand ([runbook](../operations.md#the-archive-of-access-decisions)), with fewer fields. That replaces the 90 and 400 days that ADR 0019 gives the two lanes in Loki.
- The ordinary lane is archived for as long as the audit lane, although 365 days were planned for it, because the platform keeps one directory for both.
- A full client address stands in the container log of the node until the kubelet rotates it, once `clientAddress.header` is set. The archive keeps only its network.
- The namespace of the store is `logs`, and its network policy has to admit the gateway ([platform list](../platform-requests.md)).
- The variable names keep the word Loki, because renaming them would break every environment for no change in behaviour.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Run Loki beside VictoriaLogs | rejected | a second log store on nodes whose memory is planned to the megabyte |
| Replace Loki everywhere | rejected | it breaks the existing environments, and the choice costs one adapter |
| Archive by a second push from the gateway to the bucket | rejected | a credential of the bucket in the pod that reads every request |
| Let the collector ship the audit lane alone | rejected | nothing would tell the gateway that a record arrived |
| Write decisions to PostgreSQL | rejected | the volume of reads would land on the database of the policy (ADR 0019) |
