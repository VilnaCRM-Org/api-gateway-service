# Implementation Readiness: issue #27

Stage label: `implementation-readiness`. Cross-check of `product-brief.md`, `prd.md`, `architecture.md` and `epics.md`, plan iteration 1/5, re-run on 2026-12-04 after the revision to the owner decisions A to E (`run-summary.md`).

## Issue criteria to requirements

| Issue criterion | Requirement | Proving stories |
| --- | --- | --- |
| 1. merged document with both services' paths and tags | FR-1 (with FR-3, FR-4, FR-5, FR-6, FR-27) | 2.4, 2.5, 2.7 |
| 2. retired service's paths gone | FR-2 | 2.1, 2.5, 2.7 |
| 3. one query across two subgraphs, entity reference, 200 without errors | FR-11 (with FR-7, FR-10, FR-17, FR-18) | 5.5, 6.1 |
| 4. no `Authorization` → 401 problem, no subgraph called | FR-12 | 5.4, 6.1 |
| 5. revoked session → 401 problem | FR-13 | 5.4, 6.1 |
| 6. missing permission for one field → denial | FR-14 (whole-request 403) | 5.3, 5.4, 6.1 |
| 7. non-composing SDL → 422 at activation, supergraph unchanged | FR-8 (with FR-9) | 3.2, 3.3, 3.6, 6.1 |
| 8. `GET /ping` 200 | FR-21 | 2.7, 6.1, 10.1 |

## Owner decisions of 2026-12-04 to requirements

| Decision | Requirements | Stories |
| --- | --- | --- |
| A. Hive Router primary, Cosmo Router fallback, Apollo Router dropped, Grafbase excluded | NFR-8, NFR-12, FR-19 | 1.1, 1.2, 5.5, 5.6 |
| B. Loopback sidecar per gateway pod, supergraph file, readiness gating | FR-10, FR-18, FR-31, FR-32, NFR-7, NFR-19 | 3.9, 5.5, 5.7, 9.1 |
| C. Reliable, horizontally scalable, fast, small | NFR-15 to NFR-20 | 1.1, 5.5, 8.1, 9.4, 9.5, 10.1 |
| D1. Trusted documents | FR-22, FR-23, FR-24 | 7.1 to 7.6, 8.2 |
| D2. Router bypass | FR-26 | 8.3 to 8.7 |
| D3. Authorization plan cache | FR-25 | 8.1, 8.2 |
| D4. Prebuilt, precompressed merged document | FR-4, FR-27 | 2.5, 2.8 |
| D5. Gateway-to-router transport | FR-28 | 1.1, 5.4, 9.2 |
| D6. Router-to-subgraph pooling, `PreferClose` | FR-29 | 9.3 |
| D7. Compression once at the edge | FR-30 | 8.8 |
| D8. Service-team performance rules | FR-20 | 6.4 |
| D9. Pod sizing | FR-33 | 9.4, 9.5 |
| E. Bundle updates | all artifacts | this cross-check |

## Requirements to stories

| Requirement | Stories |
| --- | --- |
| FR-1 | 2.4, 2.5, 2.7 |
| FR-2 | 2.5, 2.7 |
| FR-3 | 2.2, 2.3, 2.4 |
| FR-4 | 2.5 |
| FR-5 | 2.6, 2.7 |
| FR-6 | 2.1 |
| FR-7 | 3.5, 3.7 |
| FR-8 | 3.2, 3.3, 3.5, 3.6, 3.7, 6.1 |
| FR-9 | 1.1, 3.1, 3.2, 3.3, 3.4 |
| FR-10 | 3.8, 3.9 |
| FR-11 | 5.5, 6.1 |
| FR-12 | 5.4, 6.1 |
| FR-13 | 5.4, 6.1 |
| FR-14 | 5.2, 5.3, 5.4, 6.1 |
| FR-15 | 2.5, 5.4 |
| FR-16 | 5.1 |
| FR-17 | 4.1 |
| FR-18 | 1.1, 4.2, 5.5 |
| FR-19 | 1.2, 1.3 |
| FR-20 | 6.3, 6.4 |
| FR-21 | 2.7, 6.1, 10.1 |
| FR-22 | 7.1, 7.2, 7.6 |
| FR-23 | 7.3, 7.5, 7.6, 8.2 |
| FR-24 | 7.4, 7.5, 7.6 |
| FR-25 | 8.1, 8.2 |
| FR-26 | 8.3, 8.4, 8.5, 8.6, 8.7 |
| FR-27 | 2.8 |
| FR-28 | 1.1, 9.2 |
| FR-29 | 9.3 |
| FR-30 | 8.8 |
| FR-31 | 9.1 |
| FR-32 | 5.7, 9.1 |
| FR-33 | 9.5 |
| NFR-1 to NFR-5 | every story (repository bars), 10.1 |
| NFR-6 | 2.1, 2.5, 3.8, 3.9, 5.4, 7.3, 7.5, 8.4, 8.6 |
| NFR-7 | 5.4, 5.5, 8.6, 9.1 |
| NFR-8 | 1.1, 5.5, 5.6 |
| NFR-9 | 3.7, 4.1, 5.1, 7.2, 7.4, 8.3 |
| NFR-10 | 6.2, 9.4 |
| NFR-11 | 2.1, 2.5, 3.4, 3.8, 7.1, 7.2, 7.3 |
| NFR-12 | 1.1, 1.2 |
| NFR-13 | 2.5, 5.5, 6.3 |
| NFR-14 | 5.6 |
| NFR-15 | 1.2, 5.5, 9.1, 9.5 |
| NFR-16 | 1.1, 2.8, 9.1, 9.4, 9.5 |
| NFR-17 | 1.1, 9.2, 9.4 |
| NFR-18 | 8.1, 8.2 |
| NFR-19 | 3.9, 5.7 |
| NFR-20 | 6.2, 8.8, 9.4 |

Every story names at least one requirement in its `Covers:` line, and every requirement has at least one story (checked by script against the `Covers:` lines of `epics.md`).

## Story changes of this revision

- Kept ids, text unchanged: 1.3 (done), 2.1, 2.2 (done), 2.3 (in progress), 2.4, 2.6, 2.7, 3.1 to 3.8, 4.1, 4.2, 5.1, 5.2, 5.3.
- Kept ids, scope changed: 1.1 (refocused on Hive Router), 1.2, 2.5 (prebuild), 3.9 (supergraph file instead of the polling endpoint), 5.4 (local router endpoint), 5.5 (loopback sidecar in compose), 5.6, 6.1 (supergraph hash from the metric; depends on 5.7), 6.2, 6.3, 6.4 (performance rules).
- New: 2.8, 5.7, Epic 7 (7.1 to 7.6), Epic 8 (8.1 to 8.8), Epic 9 (9.1 to 9.5), Epic 10 (10.1).
- Removed: 6.5, replaced by 10.1 so that the final QA depends on every leaf story.

## Structural checks

- `epics.md`: 53 stories in ten epics; ids ascend in file order; each story has one `**Acceptance Criteria:**` block with Given, When and Then lines and exactly one `**Depends on:**` line; every dependency names an earlier story (checked by script).
- `architecture.md`: `## Tech Stack` names the Rust toolchain and crates only; `## Constraints` holds part (a) with the literal `(#27)` and the `story N.M` subject form first, then part (b) with the ten dispatch keys and their resolved targets, then one-line constraints, within 4,500 characters and without a fenced block; every new component has a layer or a delivery placement.
- Story-1 rule: every needed context (`authorization/iam`) is present in the live `[workspace].members`; the plan adds no context and no crate, so no scaffold story is required.
- `prd.md`: the four required level-2 headings appear in order; every original issue criterion keeps its requirement.
- Mutation budget: each new story is limited to one component or one adapter (about 20 new mutants or fewer; the CI matrix runs 30 per shard); the larger ones (5.4, 7.5, 8.6) touch one pipeline stage each.

## Findings

| Id | Artifact | Finding | Status |
| --- | --- | --- | --- |
| R-1 | `architecture.md`, Stories 5.6, 2.8, 8.8 | Protected-file changes are conditional only: a `.trivyignore` entry for an unfixed router image finding, or a `deny.toml` change if a compression crate's licence is refused. Each story stops and escalates for the `approved-config-change` label; no story edits a protected file. | resolved by plan (escalation path recorded) |
| R-2 | `research.md` | Third-party facts about Hive Router (file source keys, reload, readiness endpoint, Unix socket listener, worker setting, pool settings), native-sidecar readiness semantics and the async-graphql federation export are UNVERIFIED. Story 1.1 verifies them, and every story that relies on them depends on it directly or through 1.2. | resolved by plan |
| R-3 | `research.md`, `architecture.md` | Composition in Rust covers a strict Federation v2 subset; divergence from the reference composition is mitigated by golden fixtures (3.4) and the real router in the end-to-end proof (6.1). | accepted risk, recorded in ADR 0034 |
| R-4 | `epics.md` | Mutation budget: composition, the merged document, trusted documents, the fast path and the sidecar work are split into single-component stories. | resolved by plan |
| R-5 | `run-summary.md` | The profile's `architecture.bounded_contexts` omits `authorization/iam`, which is a live workspace member; the live members were used. | informational |
| R-6 | `epics.md`, Stories 6.1, 7.6, 8.7 | The `@federation` scenarios need containers and run in their own CI job; the default in-process suite excludes them. Story 8.7 needs a second gateway configuration with bypass disabled in that job. | resolved by plan |
| R-7 | `prd.md` | Issue criterion 6 allows a field-level error or a whole-request 403; the plan takes the whole-request 403 and ADR 0034 records it. | resolved by decision |
| R-8 | `prd.md` NFR-16, Story 9.5 | The owner's gateway memory target (about 64/128 MiB) conflicts with the IAM sizing (2 GiB request equal to limit, NFR-38), and matching worker threads to a CPU limit conflicts with the no-CPU-limit rule of ADR 0031. The plan measures and records, and Story 9.5 escalates both changes to the owner instead of deciding them. | resolved by plan (owner confirmation pending, does not block any story before 9.5) |
| R-9 | `research.md`, Story 5.7 | Router readiness gating pod readiness means a router defect on every pod removes every pod from the load balancer, REST included. Mitigated by the pinned, scanned image, the gateway's readiness gate on the router, the restart of an exited router by `restartPolicy: Always`, the manual deletion of a pod whose router hangs without exiting (`docs/operations.md`) and the rolling update that halts on unready pods; recorded in ADR 0034. | accepted risk, owner decision B |
| R-10 | `epics.md`, Story 3.9 | The polling endpoint `GET /internal/supergraph.graphql` is dropped; diagnostics use the metric `iam_gateway_supergraph_info{hash}` and a log entry per write, and Story 6.1 reads the hash from the metric. | resolved by decision |

No finding is open.

Verdict: ready
