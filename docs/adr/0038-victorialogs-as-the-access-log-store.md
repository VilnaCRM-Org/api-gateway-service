# 0038. VictoriaLogs as a store of the access log

Status: accepted by the owner on 2026-12-26, amended by [ADR 0043](0043-safe-logging.md) on 2026-12-29 (client address, digest of the credential): the gateway writes its log to its output, and only the log collector writes to the store. The cluster tests run the collector and the store and let `iam-control` read a decision back ([k3d.md](../k3d.md)).

Planning decisions: Stories 16.4 and 16.15 of `specs/29-k8s-migration/epics.md` and requirements FR-50, FR-52 and NFR-24 of the `prd.md` of `specs/8-iam-scaffolding-and-spikes/`. It amends the store of [ADR 0019](0019-security-audit-log-and-access-decision-log.md). The planning bundle calls this record 0036.

## Context

The gateway pushes the audit lane of the access log to Loki, and `iam-control` reads it back for the access-decision queries. The VilnaCRM clusters run VictoriaLogs and no Loki. Its query language and its answers differ from those of Loki. The collector of the platform (Vector) reads the output of every pod, is the only writer of the store, and cuts whatever looks like a credential or a full address out of a line.

## Decision

- `ACCESS_LOG_STORE` selects the store: `loki`, the default, or `victorialogs`. An unknown value fails at start-up.
- With `victorialogs` the gateway pushes nothing. It writes one JSON line for each record of either lane to standard output, and the collector copies the line into the store as text. `LOKI_PUSH_URL` must be unset. The gateway has no network way to the store.
- The values of that line hold letters, digits and `. _ - / { }` only; `:` becomes `|`, a space `~` and everything else `_`. A caller chooses the host and, through the decision API, the keys. Without this rule it could put `token=` or `cookie:` there and make the collector cut its own decision into something that nobody can read back. The adapter turns `|` and `~` back when it reads.
- `LOKI_TENANT_ID` means the tenant of the selected store. VictoriaLogs accepts numbers only (`N` or `N:N`), so with `victorialogs` the default is `0` and a name fails at start-up. A query names the tenant in the headers `AccountID` and `ProjectID`, because VictoriaLogs reads `X-Scope-OrgID` for a push only and would otherwise answer from tenant `0:0`.
- The store holds the line as text. A query names the streams of the gateway by namespace (`IAM_NAMESPACE`) and container, unpacks the text into fields and filters on them.
- `ACCESS_LOG_QUERY_USERNAME` and `ACCESS_LOG_QUERY_PASSWORD` are a login for a store behind a proxy. They stay unset where the store has none.
- Decisions with the same time are ordered by `decision_id`, so a page boundary between them loses and repeats none.
- The query side has one adapter per store behind the same port, so the REST and GraphQL answers, the time range limit, the page order and the 503 and 504 cases are the same with either.
- Ids stay out of the stream labels in both stores.
- Retention, in three places:

  | Place | Holds | For |
  | --- | --- | --- |
  | VictoriaLogs | the full record of the audit lane, which the API searches | 3 days in prod, 2 in test |
  | the locked archive of the platform | one short line for each record of both lanes | at least 400 days |
  | the security audit log in PostgreSQL (ADR 0019) | every change of the policy and every refused attempt | at least 400 days; the service deletes none |

  A query may span 72 hours in prod and 48 in test (`ACCESS_LOG_QUERY_MAX_RANGE`), because no store holds more. A range that starts before that window is refused with 422 and points to the archive (`ACCESS_LOG_HOT_RETENTION`), so no answer silently lacks records. A range may start up to five minutes too early, because a query for the whole window takes a moment to arrive and to page through; at worst those minutes are missing.
- `iam-gateway` writes the archive line to standard output, beside the full line. The collector of the platform finds it by the field `audit_event` and keeps the fields of its contract only. The line names the lane, and holds no path, no host and no part of a credential.
- A value of a query filter reaches the store only as a quoted literal. The adapter builds the query; no caller text is part of its syntax.

### What changes for audit-or-deny

With Loki the gateway refuses an audited or sensitive request while the store has not confirmed the last records. Nothing confirms a line on standard output, so on the clusters the gateway refuses such a request only when its own queue is full or its writer stands still. It no longer notices when the collector or the store is down, and a write to standard output that fails is only logged. What protects a record instead is that the line is on the disk of the node before anybody reads it:

| Failure | Effect on the records |
| --- | --- |
| The collector stands still | They arrive late. The collector goes on from where it stopped, until the kubelet rotates the files away |
| The store stands still | They wait in a queue of 256 MiB that the collector shares between all programs of the node. When it is full, new lines never reach the store; the short archive line still goes to the archive |
| The node or its disk is lost, or a pod is killed with records in its queue | They are lost |

The alerts `LogCollectorDown`, `LogStoreDown` and `LogLinesDropped` of the platform tell the first two.

## Consequences

- One store runs in the clusters, and the development stack keeps Loki.
- The API answers for the last days only. An older decision is found in the archive by hand ([runbook](../operations.md#the-archive-of-access-decisions)), with fewer fields. That replaces the 90 and 400 days that ADR 0019 gives the two lanes in Loki.
- The plan had an export job with alerts for lost days and a script that fetches a record. The collector of the platform writes the archive as the lines come, so there is no export that could miss a day, and its alerts take their place. `scripts/verify/archive-find.sh` searches the archive. It is tested against files in the form of the collector only, because no archive is live yet.
- The ordinary lane is archived for as long as the audit lane, although 365 days were planned for it, because the platform keeps one directory for both.
- The gateway writes the network of a client, /24 for IPv4 and /48 for IPv6, and never the address, so the container log of the node holds no address either. The archive line has the first address of that network in `source_address`. `clientAddress` of a decision is empty with either store. Until ADR 0043 the full address stood in the container log until the kubelet rotated it.
- A record has no part of a digest of the credential. Two requests are told apart by `request_id`, `subject_id` and the network.
- The collector delivers at least once. After a restart of it a decision can stand twice in an answer of the API, with the same `decisionId`.
- A decision shows in the API a few seconds after the request, when the collector has read it.
- The namespace of the store is `logs`, and its network policy has to admit `iam-control` for reading ([platform list](../platform-requests.md)).
- **That only the collector writes is not enforced while the store has no login.** Its one port takes queries and writes, so whoever takes over `iam-control` could forge or read lines of every program. A proxy that answers `/select/` only closes that; it is decided for prod and on the [platform list](../platform-requests.md).
- The login of a query goes over plain HTTP, as every call between pods of the cluster does. Whoever can record the traffic of a node could read it. So the login has to be good for reading this store and nothing else.
- The variable names keep the word Loki, because renaming them would break every environment for no change in behaviour.

## Alternatives considered

| Option | Outcome | Reason |
| --- | --- | --- |
| Run Loki beside VictoriaLogs | rejected | a second log store on nodes whose memory is planned to the megabyte |
| Replace Loki everywhere | rejected | it breaks the existing environments, and the choice costs one adapter |
| Archive by a second push from the gateway to the bucket | rejected | a credential of the bucket in the pod that reads every request |
| Push the audit lane from the gateway, and refuse audited requests while the store is silent | rejected by the owner | every pod that may push can also write forged records, and an outage of the log store would stop requests |
| Write decisions to PostgreSQL | rejected | the volume of reads would land on the database of the policy (ADR 0019) |
