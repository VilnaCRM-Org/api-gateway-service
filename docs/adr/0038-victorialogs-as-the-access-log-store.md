# 0038. VictoriaLogs as a store of the access log

Status: proposed. Accepted when the pull of the audit lane has been checked against the VictoriaLogs of the test cluster.

Planning decisions: Story 16.4 of `specs/29-k8s-migration/epics.md` and requirements FR-50, FR-52 and NFR-24 of the `prd.md` of `specs/8-iam-scaffolding-and-spikes/`. It amends the store of [ADR 0019](0019-security-audit-log-and-access-decision-log.md). The planning bundle calls this record 0036.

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
- A value of a query filter reaches the store only as a quoted literal. The adapter builds the query; no caller text is part of its syntax.

## Consequences

- One store runs in the clusters, and the development stack keeps Loki.
- How long decisions are kept is the retention of the platform. Test keeps two days, which is shorter than the 400 days of ADR 0019, so a prod value is an owner decision before the first user.
- The variable names keep the word Loki, because renaming them would break every environment for no change in behaviour.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Run Loki beside VictoriaLogs | rejected | a second log store on nodes whose memory is planned to the megabyte |
| Replace Loki everywhere | rejected | it breaks the existing environments, and the choice costs one adapter |
| Write decisions to PostgreSQL | rejected | the volume of reads would land on the database of the policy (ADR 0019) |
